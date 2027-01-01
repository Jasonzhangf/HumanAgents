//! Tier-2 Composite Surface Chip `C6 ProjectGlobalPanelsChip`
//! (`O12 UiCircuit2 + MC01..MC04 + MC06..MC08 + O11`).
//!
//! Renders the bottom multi-modal drawer / right overlay / desktop right docked column covering:
//! - Context-aware Bento Hub (`MC04`): CEO Global 4 views + Project 10 panels;
//! - 12 pill-switched panels (`MC03`) with end-to-end V1 interactive parity:
//!   - `Board`: 5 swimlanes with full task actions (`MC07`);
//!   - `Graph`: Agent call-chain DAG + scoped tasks;
//!   - `Design`: Create multi-model collaborative design session, preview `design.md`, interject/continue, finalize, deliver to Bug/Feature, stop;
//!   - `Overview`: Project metadata, pause/resume project scheduling, scoped tasks;
//!   - `Bugs`: Inline `+ 登记 Bug / Feature`, P0->P3 Top-5 select, batch dispatch, reopen;
//!   - `Tickets`: Inline `+ 新建结构化工单`, resolve/audit ticket, drill linked task/session, ReviewReceipts;
//!   - `Members`: Jump to any project/global Agent session, stop active reasoning;
//!   - `Patrol`: Live patrol jobs with 1-click `立即触发 ›` + patrol event feed;
//!   - `Browser`: Live `/api/browser/*` viewport frame preview, URL open/navigate, human takeover/release, click forwarding;
//!   - `Inbox`: Cross-Agent direct message (`agent.comm`), allowed-path add/remove, Workspace & Project create/delete;
//!   - `Memory`: Candidate review (`approve`/`remove`), 1-click `触发对账去重`, stored long-term memories list;
//!   - `Stats`: Live `/api/stats/usage` Token KPIs & per-model breakdown + hardware node CPU/RAM metrics + Provider health probe + Low-power mode;
//! - Sub-drawers for `MediaPreview`, `HtmlPreview`, `MarkdownPreview`, and `ChangesDiff`.

// @chip:circuit-pure

use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::{
    render_batch_triage_list, render_bento_grid, render_chip_btn,
    render_dot_label, render_empty_group_notice, render_empty_lane_notice,
    render_entity_action_card, render_fold_trigger, render_hairline_table,
    render_history_footer_link, render_history_task_tree_item_html,
    render_inline_input_submit_row, render_live_task_tree_html_with_runtime,
    render_planar_group_box, render_sec_label, render_sec_label_spaced,
    render_task_action_card, render_tool_trace_fold, render_unified_diff_card, BatchTriageConfig,
    BentoTileSpec, ChipBtn, EntityCardSpec, InlineSubmitRowSpec, PlanarGroupRow, TabOption,
    ToolTraceItem, TriageItemRow,
};
use crate::ops::{
    build_raw_media_url, build_task_tree_nodes, classify_task_timeline_bucket, escape_html,
    is_task_currently_active, project_task_board_lane, render_safe_markdown_html,
    resolve_task_role_badge, task_effective_dot_css_class, task_effective_status_short_label,
    ui_task_needs_human_attention,
    ui_l0_dom_projection, ui_l0_view_guard, BoardLaneId, DrawerKind, PrimaryScene,
    TaskTimelineBucket, UiL0DomProjection, UiL0ViewGuard, UiV2ChipPolicyTable,
    UI_V2_CHIP_POLICY_TABLE,
};
use pipeline_runtime::ontology::{CompositeChip, Effect};
use pipeline_runtime::operators::mux;
use crate::store::{NodeRegistryRow, UiV2AppStore};
use ha_types::TaskSnapshot;
use std::collections::BTreeMap;

const ALL_PANEL_TABS: &[TabOption<'static>] = &[
    TabOption {
        key: "board",
        label: "Board",
    },
    TabOption {
        key: "history",
        label: "任务历史",
    },
    TabOption {
        key: "graph",
        label: "调用链",
    },
    TabOption {
        key: "design",
        label: "设计",
    },
    TabOption {
        key: "overview",
        label: "总览",
    },
    TabOption {
        key: "bugs",
        label: "缺陷",
    },
    TabOption {
        key: "tickets",
        label: "工单",
    },
    TabOption {
        key: "members",
        label: "成员",
    },
    TabOption {
        key: "patrol",
        label: "巡检",
    },
    TabOption {
        key: "browser",
        label: "浏览器",
    },
    TabOption {
        key: "inbox",
        label: "收件箱",
    },
    TabOption {
        key: "memory",
        label: "记忆",
    },
    TabOption {
        key: "stats",
        label: "用量",
    },
    TabOption {
        key: "nodes",
        label: "节点",
    },
    TabOption {
        key: "workspaces",
        label: "工作空间",
    },
];

pub struct PanelsDrawerInput<'a> {
    pub store: &'a UiV2AppStore,
    pub kind: DrawerKind,
}

fn project_panels_kind(store: &UiV2AppStore) -> Result<PanelsDrawerInput<'_>, String> {
    Ok(PanelsDrawerInput {
        store,
        kind: store.drawer.drawer_kind,
    })
}

fn emit_panels_html(input: PanelsDrawerInput<'_>) -> Result<String, String> {
    let store = input.store;
    let kind = input.kind;
    Ok(mux::mux2_lazy(
        kind == DrawerKind::BentoHub,
        (),
        |_| render_bento_hub(store),
        |_| {
            mux::mux2_lazy(
                kind == DrawerKind::MediaPreview,
                (),
                |_| render_media_preview(store),
                |_| {
                    mux::mux2_lazy(
                        kind == DrawerKind::HtmlPreview,
                        (),
                        |_| render_html_preview(store),
                        |_| {
                            mux::mux2_lazy(
                                kind == DrawerKind::MarkdownPreview,
                                (),
                                |_| render_markdown_preview(store),
                                |_| {
                                    mux::mux2_lazy(
                                        kind == DrawerKind::ChangesDiff,
                                        (),
                                        |_| render_changes_diff_drawer(store),
                                        |_| {
                                            render_tabbed_panel(
                                                store,
                                                &store.drawer.active_panel_tab,
                                            )
                                        },
                                    )
                                },
                            )
                        },
                    )
                },
            )
        },
    ))
}

fn scoped_tasks_for_panel(store: &UiV2AppStore) -> Vec<&TaskSnapshot> {
    let is_global_scope = is_global_panel_scope(store);
    store
        .sse_store
        .tasks()
        .values()
        .filter(|t| {
            !t.archived
                && (is_global_scope
                    || store.task_belongs_to_project(t, &store.active_project_id)
                    || t.agent_key.as_deref() == Some(store.active_agent_key.as_str()))
        })
        .collect()
}

fn is_global_panel_scope(store: &UiV2AppStore) -> bool {
    store.scene == PrimaryScene::CeoOriginHome
        || store.active_agent_key.starts_with("global:")
        || store.active_project_id.is_empty()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CeoPulseBucket {
    Alert,
    Live,
    Idle,
}

struct CeoPulseProjectView<'a> {
    id: &'a str,
    name: String,
    bucket: CeoPulseBucket,
    status_text: String,
    summary_line: String,
    running_count: usize,
    approval_count: usize,
    active_tasks: Vec<&'a TaskSnapshot>,
}

fn ceo_pulse_tile_key(id: &str) -> String {
    format!("ceo_proj_tile:{id}")
}

fn render_ceo_active_projects(
    store: &UiV2AppStore,
    active_projects: &[CeoPulseProjectView<'_>],
) -> String {
    let mut out = String::from(r#"<div class="ceo-tile-grid">"#);
    for p in active_projects {
        let is_alert = p.bucket == CeoPulseBucket::Alert;
        let tile_key = ceo_pulse_tile_key(p.id);
        let is_open = store.folds.is_open(&tile_key);
        let state_cls = mux::mux2(is_alert, "is-alert", "is-live");
        let expanded_cls = mux::mux2(is_open, " is-expanded", "");
        let dot_cls = mux::mux2(is_alert, "alert", "live");
        let chevron_lbl = mux::mux2(is_open, "收起", "展开");
        let chevron = render_icon_svg(
            mux::mux2(is_open, IconId::ActCollapse, IconId::ActExpand),
            13,
            DotSemantic::None,
        );
        let mut badges = mux::mux2_owned(
            p.approval_count > 0,
            format!(
                r#"<span class="ceo-tile-pill is-alert" title="{} 待审">{}{}</span>"#,
                p.approval_count,
                render_icon_svg(IconId::PanelInbox, 12, DotSemantic::None),
                p.approval_count
            ),
            String::new(),
        );
        badges.push_str(&mux::mux2_owned(
            p.running_count > 0,
            format!(
                r#"<span class="ceo-tile-pill is-live" title="{} 运行"><span class="dot live" aria-hidden="true"></span>{}</span>"#,
                p.running_count,
                p.running_count
            ),
            String::new(),
        ));
        out.push_str(&format!(
            r#"<button type="button" class="ceo-proj-tile {state_cls}{expanded_cls}" data-toggle-fold="{}" aria-expanded="{is_open}"><span class="ceo-tile-head"><span class="dot {dot_cls}"></span><span class="ceo-tile-name">{}</span></span><span class="ceo-tile-summary">{}</span><span class="ceo-tile-foot"><span class="ceo-tile-pills">{badges}</span><span class="ceo-tile-caret" title="{chevron_lbl}" aria-label="{chevron_lbl}">{chevron}</span></span></button>"#,
            escape_html(&tile_key),
            escape_html(&p.name),
            escape_html(&p.summary_line),
        ));
    }
    out.push_str("</div>");

    let expanded_proj = active_projects
        .iter()
        .filter(|p| store.folds.is_open(&ceo_pulse_tile_key(p.id)))
        .last();
    out.push_str(&mux::mux_opt_lazy(
        expanded_proj,
        |ep| {
            let is_alert = ep.bucket == CeoPulseBucket::Alert;
            let dot_cls = mux::mux2(is_alert, "alert", "live");
            let tile_key = ceo_pulse_tile_key(ep.id);
            let mut drawer = format!(
                r#"<div class="ceo-tile-drawer" data-expanded-project="{}"><div class="ceo-tile-drawer-head"><span class="pulse-proj-name"><span class="dot {dot_cls}"></span><span>{}</span><span class="node-state">{}</span></span><span class="ceo-tile-drawer-actions"><button type="button" class="text-link" data-select-project="{}">进入原项目 ›</button><button type="button" class="text-link-mini" data-toggle-fold="{}">收起</button></span></div>"#,
                escape_html(ep.id),
                escape_html(&ep.name),
                escape_html(&ep.status_text),
                escape_html(ep.id),
                escape_html(&tile_key),
            );
            drawer.push_str(&mux::mux2_lazy(
                ep.approval_count > 0,
                (),
                |_| {
                    format!(
                        r#"<div class="ceo-tile-approval-proj"><span><span class="dot alert"></span> {} 项待审批</span><button type="button" class="text-link" data-select-project="{}">前往原项目审批 ›</button></div>"#,
                        ep.approval_count,
                        escape_html(ep.id),
                    )
                },
                |_| String::new(),
            ));
            drawer.push_str(&mux::mux2_lazy(
                !ep.active_tasks.is_empty(),
                (),
                |_| {
                    let tree = build_task_tree_nodes(&ep.active_tasks);
                    render_live_task_tree_html_with_runtime(&tree, false, &store.task_runtime_status)
                },
                |_| {
                    r#"<div class="ceo-tile-empty">暂无实时运行任务树，点击右上角进入原项目查看</div>"#
                        .to_string()
                },
            ));
            drawer.push_str("</div>");
            drawer
        },
        String::new,
    ));
    out
}

fn render_ceo_overview_pulse_tiles_inner(store: &UiV2AppStore) -> String {
    let all_tasks: Vec<&TaskSnapshot> = store.sse_store.tasks().values().collect();
    // Single owner of “running” counts across sidebar / workers drawer / project overview:
    // only tasks whose runtime status is genuinely executing are counted as running.
    let workers = crate::ops::build_global_workers_distribution(store);
    let total_projected_approvals_count = store.total_projected_approval_count();
    let mut alert_list: Vec<(usize, CeoPulseProjectView<'_>)> = Vec::new();
    let mut live_list: Vec<(usize, CeoPulseProjectView<'_>)> = Vec::new();
    let mut idle_list: Vec<CeoPulseProjectView<'_>> = Vec::new();

    for p in &store.projects {
        let p_active: Vec<&TaskSnapshot> = all_tasks
            .iter()
            .copied()
            .filter(|t| store.task_belongs_to_project(t, &p.id) && is_task_currently_active(t))
            .collect();
        let attn_count = p_active
            .iter()
            .filter(|t| classify_task_timeline_bucket(t) == TaskTimelineBucket::Attention)
            .count();
        // TaskSnapshot (via the shared timeline attention classifier) is the single authoritative
        // source for pending human decisions; no more `.max()` fusion with inbox/alert counts.
        let approval_count = attn_count;
        let running_count = workers.project_running_count(&p.id);

        let lead_task = p_active
            .iter()
            .copied()
            .find(|t| classify_task_timeline_bucket(t) == TaskTimelineBucket::Attention)
            .or_else(|| p_active.iter().copied().find(|t| t.parent_task_id.is_none()))
            .or_else(|| p_active.first().copied());
        let summary_line = mux::mux_opt_lazy(
            lead_task.filter(|t| !t.title.trim().is_empty()),
            |t| t.title.trim().to_string(),
            || {
                mux::mux2_owned(
                    approval_count > 0,
                    format!("原项目有 {approval_count} 项待审批"),
                    mux::mux2_owned(
                        running_count > 0,
                        format!("{running_count} 个任务推进中"),
                        "当前无运行任务".to_string(),
                    ),
                )
            },
        );

        let alert_view = CeoPulseProjectView {
            id: &p.id,
            name: p.name.clone(),
            bucket: CeoPulseBucket::Alert,
            status_text: format!("{approval_count} 待审"),
            summary_line: summary_line.clone(),
            running_count,
            approval_count,
            active_tasks: p_active.clone(),
        };
        alert_list.extend(mux::mux2_owned(
            approval_count > 0,
            vec![(approval_count, alert_view)],
            Vec::new(),
        ));

        let live_view = CeoPulseProjectView {
            id: &p.id,
            name: p.name.clone(),
            bucket: CeoPulseBucket::Live,
            status_text: format!("{running_count} 运行中"),
            summary_line: summary_line.clone(),
            running_count,
            approval_count: 0,
            active_tasks: p_active.clone(),
        };
        live_list.extend(mux::mux2_owned(
            approval_count == 0 && running_count > 0,
            vec![(running_count, live_view)],
            Vec::new(),
        ));

        let idle_view = CeoPulseProjectView {
            id: &p.id,
            name: p.name.clone(),
            bucket: CeoPulseBucket::Idle,
            status_text: "空闲".to_string(),
            summary_line,
            running_count: 0,
            approval_count: 0,
            active_tasks: Vec::new(),
        };
        idle_list.extend(mux::mux2_owned(
            approval_count == 0 && running_count == 0,
            vec![idle_view],
            Vec::new(),
        ));
    }

    alert_list.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    live_list.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));

    let mut active_projects: Vec<CeoPulseProjectView<'_>> = Vec::new();
    active_projects.extend(alert_list.into_iter().map(|(_, v)| v));
    active_projects.extend(live_list.into_iter().map(|(_, v)| v));

    let pulse_right = mux::mux2_owned(
        total_projected_approvals_count > 0,
        format!(
            r#"<button type="button" class="text-link" data-route="nav.ceo_pulse">{total_projected_approvals_count} 项待审批 ›</button>"#
        ),
        r#"<button type="button" class="text-link" data-goto-panel="overview">看板 ›</button>"#
            .to_string(),
    );
    let pulse_head_ic = render_icon_svg(IconId::PanelOverview, 15, DotSemantic::None);
    let mut out = format!(
        r#"<section class="tree-block" aria-label="项目实时态势"><div class="section-head"><span class="section-head-title" style="display:inline-flex;align-items:center;gap:6px;">{pulse_head_ic}<span>项目实时态势</span></span>{pulse_right}</div>"#
    );
    out.push_str(&mux::mux2_lazy(
        active_projects.is_empty(),
        (),
        |_| String::new(),
        |_| render_ceo_active_projects(store, &active_projects),
    ));

    out.push_str(&mux::mux2_lazy(
        idle_list.is_empty(),
        (),
        |_| String::new(),
        |_| {
            let idle_open = store.folds.is_open("ceo_idle_projects");
            let mut idle_out = render_fold_trigger(
                "ceo_idle_projects",
                &format!("空闲项目（{} 个）", idle_list.len()),
                idle_open,
            );
            idle_out.push_str(&mux::mux2_lazy(
                idle_open,
                (),
                |_| {
                    let mut children = String::from(r#"<div class="tree-children">"#);
                    for p in &idle_list {
                        children.push_str(&format!(
                            r#"<div class="tree-branch edge-done"><button type="button" class="node-row" data-select-project="{}"><span class="node-main"><span class="dot idle"></span><span class="node-title is-done">{}</span></span><span class="node-state">进入 ›</span></button></div>"#,
                            escape_html(p.id),
                            escape_html(&p.name),
                        ));
                    }
                    children.push_str("</div>");
                    children
                },
                |_| String::new(),
            ));
            idle_out
        },
    ));
    out.push_str("</section>");
    out
}

fn render_ceo_overview_pulse_tiles(store: &UiV2AppStore) -> String {
    mux::mux2_lazy(
        store.projects.is_empty(),
        (),
        |_| String::new(),
        |_| render_ceo_overview_pulse_tiles_inner(store),
    )
}

fn render_bento_hub(store: &UiV2AppStore) -> String {
    let open_bugs = store.bugs.iter().filter(|b| !b.dispatched).count();
    let bug_dot = mux::mux2(
        open_bugs > 0,
        DotSemantic::Abnormal,
        DotSemantic::Normal,
    );

    let mut out = String::with_capacity(4400);
    out.push_str(&mux::mux2_lazy(
        store.scene == PrimaryScene::CeoOriginHome,
        (),
        |_| {
            let mut ceo_out = String::new();
            ceo_out.push_str(&render_sec_label("全局工具", ""));
            let global_tiles = vec![
                BentoTileSpec {
                    key: "overview".into(),
                    title: "Overview 全局态势".into(),
                    subtitle: "跨项目状态与待审批".into(),
                    icon: IconId::PanelOverview,
                    dot: DotSemantic::Normal,
                    action_hint: Some("查看 ›".into()),
                },
                BentoTileSpec {
                    key: "history".into(),
                    title: "任务历史".into(),
                    subtitle: "已收拢的完成与归档任务".into(),
                    icon: IconId::PanelBoard,
                    dot: DotSemantic::None,
                    action_hint: Some("查看 ›".into()),
                },
                BentoTileSpec {
                    key: "memory".into(),
                    title: "全局记忆中心".into(),
                    subtitle: format!("{} 条待 Reviewer 晋升", store.memory_candidates.len()),
                    icon: IconId::PanelMemory,
                    dot: DotSemantic::Normal,
                    action_hint: Some("审批 ›".into()),
                },
                BentoTileSpec {
                    key: "stats".into(),
                    title: "监控与用量".into(),
                    subtitle: "Token 统计 · Provider 探活".into(),
                    icon: IconId::PanelStats,
                    dot: DotSemantic::Normal,
                    action_hint: Some("监控 ›".into()),
                },
                BentoTileSpec {
                    key: "nodes".into(),
                    title: "远程节点监控".into(),
                    subtitle: format!("{} 台主机在线 · CPU/内存 · 低功耗", store.hosts.len().max(1)),
                    icon: IconId::PanelStats,
                    dot: DotSemantic::Normal,
                    action_hint: Some("查看 ›".into()),
                },
                BentoTileSpec {
                    key: "workspaces".into(),
                    title: "工作空间管理".into(),
                    subtitle: "注册工作区 · 新建子项目 · 移除".into(),
                    icon: IconId::SpaceMenu,
                    dot: DotSemantic::None,
                    action_hint: Some("管理 ›".into()),
                },
                BentoTileSpec {
                    key: "inbox".into(),
                    title: "访问与目录".into(),
                    subtitle: "会话消息与目录白名单".into(),
                    icon: IconId::PanelInbox,
                    dot: DotSemantic::None,
                    action_hint: Some("管理 ›".into()),
                },
                BentoTileSpec {
                    key: "patrol".into(),
                    title: "全局 2h 定时巡检".into(),
                    subtitle: "看门狗与一键触发自愈".into(),
                    icon: IconId::PanelPatrol,
                    dot: DotSemantic::Normal,
                    action_hint: Some("查看 ›".into()),
                },
            ];
            ceo_out.push_str(&render_bento_grid("data-goto-panel", &global_tiles));
            ceo_out
        },
        |_| String::new(),
    ));

    let proj_name = mux::mux2_owned(
        store.active_project_id.is_empty(),
        "全局工作台".to_string(),
        store.project_display_name(Some(&store.active_project_id), None),
    );
    out.push_str(&render_sec_label_spaced(&proj_name, "", 12));

    let project_tiles = vec![
        BentoTileSpec {
            key: "history".into(),
            title: "任务历史".into(),
            subtitle: "按树查看已完成与归档任务".into(),
            icon: IconId::PanelBoard,
            dot: DotSemantic::None,
            action_hint: Some("查看 ›".into()),
        },
        BentoTileSpec {
            key: "graph".into(),
            title: "调用链".into(),
            subtitle: "主控 → Worker / Reviewer".into(),
            icon: IconId::PanelGraph,
            dot: DotSemantic::Normal,
            action_hint: Some("展开 ›".into()),
        },
        BentoTileSpec {
            key: "design".into(),
            title: "Design 协同群聊".into(),
            subtitle: "多模型会审 · 定稿转单".into(),
            icon: IconId::PanelDesign,
            dot: DotSemantic::None,
            action_hint: Some("展开 ›".into()),
        },
        BentoTileSpec {
            key: "bugs".into(),
            title: "Bugs 缺陷账本".into(),
            subtitle: format!("{open_bugs} 项待派发 · P0→P3"),
            icon: IconId::PanelBugs,
            dot: bug_dot,
            action_hint: Some("派发 ›".into()),
        },
        BentoTileSpec {
            key: "tickets".into(),
            title: "工单".into(),
            subtitle: "新建/完结工单 · ReviewReceipt".into(),
            icon: IconId::PanelTickets,
            dot: DotSemantic::Normal,
            action_hint: Some("查看 ›".into()),
        },
        BentoTileSpec {
            key: "overview".into(),
            title: "Overview 项目总览".into(),
            subtitle: "任务状态总览".into(),
            icon: IconId::PanelOverview,
            dot: DotSemantic::None,
            action_hint: Some("查看 ›".into()),
        },
        BentoTileSpec {
            key: "members".into(),
            title: "Members 成员编队".into(),
            subtitle: "进入会话 · 停止活跃执行".into(),
            icon: IconId::PanelMembers,
            dot: DotSemantic::Normal,
            action_hint: Some("跳转 ›".into()),
        },
        BentoTileSpec {
            key: "patrol".into(),
            title: "Patrol 巡检自愈".into(),
            subtitle: "定时巡检与手动立即触发".into(),
            icon: IconId::PanelPatrol,
            dot: DotSemantic::Normal,
            action_hint: Some("查看 ›".into()),
        },
        BentoTileSpec {
            key: "browser".into(),
            title: "浏览器".into(),
            subtitle: "实时预览与人工操作".into(),
            icon: IconId::PanelBrowser,
            dot: DotSemantic::None,
            action_hint: Some("打开 ›".into()),
        },
        BentoTileSpec {
            key: "memory".into(),
            title: "Memory 记忆中心".into(),
            subtitle: format!("{} 条候选待审 · 长期记忆", store.memory_candidates.len()),
            icon: IconId::PanelMemory,
            dot: DotSemantic::Normal,
            action_hint: Some("审批 ›".into()),
        },
    ];
    out.push_str(&render_bento_grid("data-goto-panel", &project_tiles));
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoardLaneBucket {
    Archived,
    Attention,
    Done,
    Running,
    Waiting,
}

fn classify_board_lane_bucket(t: &TaskSnapshot) -> BoardLaneBucket {
    let timeline = classify_task_timeline_bucket(t);
    let lane = project_task_board_lane(t);
    mux::mux2(
        timeline == TaskTimelineBucket::Archived || lane == BoardLaneId::Archived,
        BoardLaneBucket::Archived,
        mux::mux2(
            timeline == TaskTimelineBucket::Attention,
            BoardLaneBucket::Attention,
            mux::mux2(
                timeline == TaskTimelineBucket::History || lane == BoardLaneId::Completed,
                BoardLaneBucket::Done,
                mux::mux2(
                    lane == BoardLaneId::ReadyForReview,
                    BoardLaneBucket::Attention,
                    mux::mux2(
                        lane == BoardLaneId::Running,
                        BoardLaneBucket::Running,
                        BoardLaneBucket::Waiting,
                    ),
                ),
            ),
        ),
    )
}

fn board_desc_text(task: &TaskSnapshot) -> String {
    let raw = task
        .progress_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(task.title.trim());
    let first = raw.lines().next().unwrap_or("").trim();
    let clipped: String = first.chars().take(90).collect();
    mux::mux2_owned(
        first.chars().count() > 90,
        format!("{clipped}…"),
        clipped,
    )
}

fn format_tok_compact(n: u64) -> String {
    mux::priority_mux_lazy(
        n,
        [
            (n == 0, |_| "0".to_string()),
            (n == 131_072, |_| "128K".to_string()),
            (n == 65_536, |_| "64K".to_string()),
            (n == 262_144, |_| "256K".to_string()),
            (n == 1_048_576, |_| "1.0M".to_string()),
            (n >= 1_000_000, |v| {
                let m = (v as f64) / 1_000_000.0;
                mux::mux2_owned(m >= 10.0, format!("{m:.0}M"), format!("{m:.1}M").replace(".0M", "M"))
            }),
            (n >= 1_000, |v| {
                let k = (v as f64) / 1_000.0;
                mux::mux2_owned(k >= 100.0, format!("{k:.0}K"), format!("{k:.1}K").replace(".0K", "K"))
            }),
        ],
        |v| v.to_string(),
    )
}

fn task_tree_root_id<'a>(
    task: &'a TaskSnapshot,
    by_id: &BTreeMap<&'a str, &'a TaskSnapshot>,
) -> &'a str {
    let mut cur = task.task_id.as_str();
    let mut seen = std::collections::BTreeSet::new();
    seen.insert(cur);
    (0..16).for_each(|_| {
        let next = by_id
            .get(cur)
            .and_then(|t| t.parent_task_id.as_deref())
            .filter(|pid| by_id.contains_key(*pid) && seen.insert(*pid));
        next.into_iter().for_each(|pid| cur = pid);
    });
    cur
}

fn build_scoped_root_groups<'a>(
    scoped_tasks: &'a [&'a TaskSnapshot],
) -> Vec<(&'a TaskSnapshot, Vec<&'a TaskSnapshot>)> {
    let by_id: BTreeMap<&str, &TaskSnapshot> = scoped_tasks
        .iter()
        .map(|t| (t.task_id.as_str(), *t))
        .collect();
    let mut grouped: BTreeMap<&str, Vec<&TaskSnapshot>> = BTreeMap::new();
    scoped_tasks.iter().copied().for_each(|t| {
        let root_id = task_tree_root_id(t, &by_id);
        grouped.entry(root_id).or_default().push(t);
    });
    let mut out: Vec<(&TaskSnapshot, Vec<&TaskSnapshot>)> = grouped
        .into_iter()
        .filter_map(|(rid, mut members)| {
            members.sort_by(|a, b| {
                let a_root = a.task_id == rid;
                let b_root = b.task_id == rid;
                b_root
                    .cmp(&a_root)
                    .then_with(|| a.created_at.cmp(&b.created_at))
                    .then_with(|| a.task_id.cmp(&b.task_id))
            });
            let root = by_id.get(rid).copied().or_else(|| members.first().copied())?;
            Some((root, members))
        })
        .collect();
    out.sort_by(|a, b| {
        b.0.updated_at
            .cmp(&a.0.updated_at)
            .then_with(|| a.0.task_id.cmp(&b.0.task_id))
    });
    out
}

fn classify_root_group_bucket(
    store: &UiV2AppStore,
    root: &TaskSnapshot,
    members: &[&TaskSnapshot],
) -> BoardLaneBucket {
    let has_attention = members.iter().any(|t| {
        let b = classify_board_lane_bucket(t);
        b == BoardLaneBucket::Attention || ui_task_needs_human_attention(t)
    });
    let has_running = members.iter().any(|t| {
        store.is_task_board_live_working(t)
            || classify_board_lane_bucket(t) == BoardLaneBucket::Running
    });
    let has_waiting = members.iter().any(|t| {
        let b = classify_board_lane_bucket(t);
        b == BoardLaneBucket::Waiting
    });
    mux::priority_mux(
        [
            (has_attention, BoardLaneBucket::Attention),
            (has_running, BoardLaneBucket::Running),
            (has_waiting, BoardLaneBucket::Waiting),
        ],
        classify_board_lane_bucket(root),
    )
}

fn task_plan_progress(task: &TaskSnapshot) -> (usize, usize) {
    let total = task
        .plan_steps
        .iter()
        .filter(|s| s.status != ha_types::PlanStepStatus::Removed)
        .count();
    let done = task
        .plan_steps
        .iter()
        .filter(|s| s.status == ha_types::PlanStepStatus::Done)
        .count();
    (done, total)
}

fn tree_plan_progress(members: &[&TaskSnapshot]) -> (usize, usize, usize) {
    let (done_steps, total_steps) = members.iter().fold((0usize, 0usize), |(d, tot), t| {
        let (td, tt) = task_plan_progress(t);
        (d.saturating_add(td), tot.saturating_add(tt))
    });
    let (done, total) = mux::mux2(
        total_steps > 0,
        (done_steps, total_steps),
        {
            let completed_nodes = members
                .iter()
                .filter(|t| classify_board_lane_bucket(t) == BoardLaneBucket::Done)
                .count();
            (completed_nodes, members.len())
        },
    );
    let pct = mux::mux2(
        total > 0,
        done.saturating_mul(100) / total.max(1),
        0usize,
    );
    (done, total, pct)
}

fn tree_org_summary(store: &UiV2AppStore, members: &[&TaskSnapshot]) -> (String, usize, usize, usize) {
    let (leads, workers, reviewers, running, waiting, blocked) = members.iter().fold(
        (0usize, 0usize, 0usize, 0usize, 0usize, 0usize),
        |(l, w, r, run, wait, blk), t| {
            let role = resolve_task_role_badge(t).1;
            let is_lead = role == "Leader" || role == "Lead" || role == "编排";
            let is_rev = role == "Reviewer" || role == "审查" || role == "审计";
            let is_wrk = !is_lead && !is_rev && t.subagent_role.is_some();
            let is_run = store.is_task_board_live_working(t);
            let is_blk = t.status == ha_types::TaskStatus::Blocked
                || ui_task_needs_human_attention(t);
            let is_wait = !is_run && !is_blk && is_task_currently_active(t);
            (
                l + usize::from(is_lead),
                w + usize::from(is_wrk),
                r + usize::from(is_rev),
                run + usize::from(is_run),
                wait + usize::from(is_wait),
                blk + usize::from(is_blk),
            )
        },
    );
    let mut parts: Vec<String> = Vec::new();
    mux::mux2_lazy(leads > 0, &mut parts, |p| p.push(format!("{leads} Lead")), |_| ());
    mux::mux2_lazy(workers > 0, &mut parts, |p| p.push(format!("{workers} Workers")), |_| ());
    mux::mux2_lazy(reviewers > 0, &mut parts, |p| p.push(format!("{reviewers} Reviewer")), |_| ());
    mux::mux2_lazy(
        parts.is_empty(),
        &mut parts,
        |p| p.push(format!("{} 成员", members.len())),
        |_| (),
    );
    (parts.join(" · "), running, waiting, blocked)
}

fn task_wait_or_blocker_text(
    task: &TaskSnapshot,
    by_id: &BTreeMap<&str, &TaskSnapshot>,
    store: &UiV2AppStore,
) -> (String, bool) {
    let is_blk = task.status == ha_types::TaskStatus::Blocked
        || ui_task_needs_human_attention(task);
    let ask_txt = task
        .waiting_question
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let clipped: String = s.chars().take(48).collect();
            format!("等审批: {clipped}")
        });
    let err_txt = is_blk
        .then(|| {
            task.error
                .as_ref()
                .map(|e| e.message.trim())
                .filter(|s| !s.is_empty())
                .map(|s| {
                    let clipped: String = s.chars().take(48).collect();
                    format!("阻塞: {clipped}")
                })
        })
        .flatten();
    let pending_deps: Vec<String> = task
        .depends_on
        .iter()
        .filter_map(|dep_id| by_id.get(dep_id.as_str()).copied())
        .filter(|dep| classify_board_lane_bucket(dep) != BoardLaneBucket::Done)
        .map(|dep| dep.title.trim().chars().take(18).collect::<String>())
        .filter(|s| !s.is_empty())
        .collect();
    let dep_txt = (!pending_deps.is_empty()).then(|| format!("等 {}", pending_deps.join(", ")));
    let active_kids = by_id
        .values()
        .filter(|t| {
            t.parent_task_id.as_deref() == Some(task.task_id.as_str())
                && is_task_currently_active(t)
                && !store.is_task_board_live_working(task)
        })
        .count();
    let kid_txt = (active_kids > 0 && !store.is_task_board_live_working(task))
        .then(|| format!("等 {active_kids} 个子任务"));
    let text = ask_txt
        .or(err_txt)
        .or(dep_txt)
        .or(kid_txt)
        .unwrap_or_default();
    (text, is_blk)
}

fn render_mentions_interactive(text: &str, members: &[&TaskSnapshot]) -> String {
    let find_target = |tok: &str| -> Option<&str> {
        let low = tok.to_ascii_lowercase();
        members
            .iter()
            .find(|m| {
                let role_low = resolve_task_role_badge(m).1.to_ascii_lowercase();
                m.task_id.eq_ignore_ascii_case(tok)
                    || ((low == "leader" || low == "lead")
                        && (role_low == "leader" || role_low == "lead" || role_low == "编排"))
                    || m.title.eq_ignore_ascii_case(tok)
            })
            .map(|m| m.task_id.as_str())
    };
    let mut parts = text.split('@');
    let first = parts.next().map(escape_html).unwrap_or_default();
    let rest: String = parts
        .map(|seg| {
            let tok_len = seg
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':'))
                .count();
            let (tok, tail) = seg.split_at(tok_len);
            let head = mux::mux2_lazy(
                tok.is_empty(),
                (),
                |_| "@".to_string(),
                |_| {
                    mux::mux_opt_lazy(
                        find_target(tok),
                        |tid| {
                            format!(
                                r#"<button type="button" class="ha-mention-btn" data-board-jump-node="{}">@{}</button>"#,
                                escape_html(tid),
                                escape_html(tok),
                            )
                        },
                        || format!(r#"<span class="ha-mention-btn">@{}</span>"#, escape_html(tok)),
                    )
                },
            );
            format!("{head}{}", escape_html(tail))
        })
        .collect();
    format!("{first}{rest}")
}

fn compute_dag_waves<'a>(members: &[&'a TaskSnapshot]) -> BTreeMap<usize, Vec<&'a TaskSnapshot>> {
    let by_id: BTreeMap<&str, &TaskSnapshot> = members
        .iter()
        .map(|t| (t.task_id.as_str(), *t))
        .collect();
    let mut depth: BTreeMap<&str, usize> = members
        .iter()
        .map(|t| (t.task_id.as_str(), 0usize))
        .collect();
    let max_iters = members.len().min(24);
    (0..max_iters).for_each(|_| {
        members.iter().for_each(|t| {
            let tid = t.task_id.as_str();
            let p_depth = t
                .parent_task_id
                .as_deref()
                .filter(|p| by_id.contains_key(*p))
                .and_then(|pid| depth.get(pid).copied())
                .map(|d| d.saturating_add(1).min(12))
                .unwrap_or(0);
            let d_depth = t
                .depends_on
                .iter()
                .filter(|dep| by_id.contains_key(dep.as_str()))
                .filter_map(|dep| depth.get(dep.as_str()).copied())
                .map(|d| d.saturating_add(1).min(12))
                .max()
                .unwrap_or(0);
            let best = p_depth.max(d_depth);
            depth
                .get_mut(tid)
                .into_iter()
                .for_each(|cur| *cur = (*cur).max(best));
        });
    });
    let mut cols: BTreeMap<usize, Vec<&TaskSnapshot>> = BTreeMap::new();
    members.iter().copied().for_each(|t| {
        let w = depth.get(t.task_id.as_str()).copied().unwrap_or(0);
        cols.entry(w).or_default().push(t);
    });
    cols
}

fn dag_wave_label(wave: usize, nodes: &[&TaskSnapshot]) -> String {
    let all_rev = !nodes.is_empty()
        && nodes.iter().all(|t| {
            let r = resolve_task_role_badge(t).1;
            r == "Reviewer" || r == "审查" || r == "审计"
        });
    let all_lead = !nodes.is_empty()
        && nodes.iter().all(|t| {
            let r = resolve_task_role_badge(t).1;
            r == "Leader" || r == "Lead" || r == "编排"
        });
    let any_dep = nodes.iter().any(|t| !t.depends_on.is_empty());
    mux::priority_mux_lazy(
        wave,
        [
            (wave == 0, |_| "入口 · Root".to_string()),
            (all_rev, |_| "终审 · Reviewer".to_string()),
            (all_lead, |_| "编排 · Lead".to_string()),
            (any_dep, |w| format!("汇聚 · Wave {w}")),
        ],
        |w| format!("并行 · Wave {w}"),
    )
}

/// Shared pure SVG+HTML DAG renderer reused by BOTH Board Layer 2 and Graph panel.
fn render_shared_dag_html(
    store: &UiV2AppStore,
    root_id: &str,
    members: &[&TaskSnapshot],
    selected_node_id: Option<&str>,
    click_attr: &str,
) -> String {
    let by_id: BTreeMap<&str, &TaskSnapshot> = members
        .iter()
        .map(|t| (t.task_id.as_str(), *t))
        .collect();
    let cols = compute_dag_waves(members);
    let connected: std::collections::BTreeSet<&str> = selected_node_id
        .map(|sid| {
            let mut set = std::collections::BTreeSet::new();
            set.insert(sid);
            members.iter().for_each(|t| {
                let is_sel = t.task_id == sid;
                mux::mux2_lazy(
                    is_sel,
                    &mut set,
                    |s| {
                        t.parent_task_id.as_deref().into_iter().for_each(|p| {
                            s.insert(p);
                        });
                        t.depends_on.iter().for_each(|d| {
                            s.insert(d.as_str());
                        });
                    },
                    |s| {
                        let child_of_sel = t.parent_task_id.as_deref() == Some(sid);
                        let dep_on_sel = t.depends_on.iter().any(|d| d == sid);
                        mux::mux2_lazy(
                            child_of_sel || dep_on_sel,
                            s,
                            |s2| {
                                s2.insert(t.task_id.as_str());
                            },
                            |_| (),
                        );
                    },
                );
            });
            set
        })
        .unwrap_or_default();
    let marker_id = format!("ha-dep-arrow-{}", escape_html(root_id));
    let cols_html: String = cols
        .iter()
        .map(|(wave, nodes)| {
            let wlabel = dag_wave_label(*wave, nodes);
            let nodes_html: String = nodes
                .iter()
                .map(|t| {
                    let tid = escape_html(&t.task_id);
                    let click_val = mux::mux2(click_attr == "data-board-root", root_id, t.task_id.as_str());
                    let parent_attr = t
                        .parent_task_id
                        .as_deref()
                        .filter(|p| by_id.contains_key(*p))
                        .unwrap_or("");
                    let deps_csv: String = t
                        .depends_on
                        .iter()
                        .filter(|d| by_id.contains_key(d.as_str()))
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(",");
                    let is_sel = selected_node_id == Some(t.task_id.as_str());
                    let is_dim = selected_node_id.is_some() && !connected.contains(t.task_id.as_str());
                    let sel_cls = mux::mux2(is_sel, " is-selected", "");
                    let dim_cls = mux::mux2(is_dim, " is-dimmed", "");
                    let role = escape_html(resolve_task_role_badge(t).1);
                    let rt = store.task_runtime_status.get(&t.task_id).copied();
                    let dot_cls = task_effective_dot_css_class(t, rt);
                    let status_lbl = escape_html(task_effective_status_short_label(t, rt));
                    let (done, total) = task_plan_progress(t);
                    let (eff_done, eff_total, pct) = mux::mux2(
                        total > 0,
                        (done, total, done.saturating_mul(100) / total.max(1)),
                        {
                            let d = usize::from(classify_board_lane_bucket(t) == BoardLaneBucket::Done);
                            (d, 1, d.saturating_mul(100))
                        },
                    );
                    let scope_html = mux::mux2_lazy(
                        t.write_scope.is_empty(),
                        (),
                        |_| r#"<div class="ha-node-scope is-readonly">只读探测</div>"#.to_string(),
                        |_| {
                            let extra = mux::mux2_owned(
                                t.write_scope.len() > 1,
                                format!(" +{}", t.write_scope.len() - 1),
                                String::new(),
                            );
                            format!(
                                r#"<div class="ha-node-scope" title="{}">{}{extra}</div>"#,
                                escape_html(&t.write_scope.join(", ")),
                                escape_html(&t.write_scope[0]),
                            )
                        },
                    );
                    let (wait_txt, is_blk) = task_wait_or_blocker_text(t, &by_id, store);
                    let wait_html = mux::mux2_lazy(
                        wait_txt.is_empty(),
                        (),
                        |_| String::new(),
                        |_| {
                            let wcls = mux::mux2(is_blk, "ha-node-wait is-blocker", "ha-node-wait");
                            format!(r#"<div class="{wcls}">{}</div>"#, escape_html(&wait_txt))
                        },
                    );
                    let fill_mod = mux::priority_mux(
                        [
                            (is_blk, "is-blocked"),
                            (classify_board_lane_bucket(t) == BoardLaneBucket::Done, "is-done"),
                            (store.is_task_board_live_working(t), "is-running"),
                        ],
                        "is-waiting",
                    );
                    format!(
                        r#"<button type="button" class="ha-dag-node{sel_cls}{dim_cls}" {click_attr}="{}" data-dag-node-id="{tid}" data-dag-parent="{}" data-dag-deps="{}"><div class="ha-node-top"><span class="ha-role-badge">{role}</span><span class="ha-node-status"><span class="dot {dot_cls}" aria-hidden="true"></span>{status_lbl}</span></div><div class="ha-node-name">{}</div><div class="ha-progress-wrap"><div class="ha-progress-track"><div class="ha-progress-fill {fill_mod}" style="width:{pct}%"></div></div><span class="ha-progress-label tabular">{eff_done}/{eff_total}</span></div>{scope_html}{wait_html}</button>"#,
                        escape_html(click_val),
                        escape_html(parent_attr),
                        escape_html(&deps_csv),
                        escape_html(t.title.trim()),
                    )
                })
                .collect();
            format!(
                r#"<div class="ha-dag-col"><div class="ha-dag-col-label"><span>{}</span><span>{}</span></div>{nodes_html}</div>"#,
                escape_html(&wlabel),
                nodes.len(),
            )
        })
        .collect();
    format!(
        r#"<div class="ha-dag-scroll"><div class="ha-dag-canvas" data-ha-dag="1" data-dag-root="{}"><svg class="ha-dag-svg" aria-hidden="true"><defs><marker id="{marker_id}" markerWidth="7" markerHeight="7" refX="6" refY="3.5" orient="auto"><polygon points="0 0.7, 6.5 3.5, 0 6.3" fill="var(--status-warning)"></polygon></marker></defs></svg>{cols_html}</div></div>"#,
        escape_html(root_id),
    )
}

fn render_member_telemetry_strip(store: &UiV2AppStore, task_id: &str) -> String {
    let tele = store.task_live_telemetry.get(task_id);
    let default_win = store.provider_model.context_limit_tokens as u64;
    let model = tele
        .map(|t| t.model.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("auto");
    let win_tokens = tele
        .map(|t| t.context_window_tokens)
        .filter(|v| *v > 0)
        .unwrap_or(default_win);
    let win_lbl = mux::mux2_owned(win_tokens > 0, format_tok_compact(win_tokens), "--".to_string());
    let has_run = tele.is_some_and(|t| t.step_count > 0 || t.last_request_input_tokens > 0 || t.input_tokens > 0);
    mux::mux2_lazy(
        has_run,
        (),
        |_| {
            let t = tele.unwrap();
            let ctx_tok = mux::mux2(t.last_request_input_tokens > 0, t.last_request_input_tokens, t.input_tokens);
            let ctx_pct = mux::mux2(win_tokens > 0, ctx_tok.saturating_mul(100) / win_tokens.max(1), 0u64);
            let single_tok = t.last_request_input_tokens.saturating_add(t.last_request_output_tokens);
            let single_lbl = mux::mux2_owned(
                single_tok > 0,
                format!("{} tok", format_tok_compact(single_tok)),
                "--".to_string(),
            );
            let hit_pct = mux::mux2(
                t.input_tokens > 0,
                Some((t.cached_input_tokens as f64) * 100.0 / (t.input_tokens as f64)),
                mux::mux2(
                    t.last_request_input_tokens > 0,
                    Some((t.last_request_cached_input_tokens as f64) * 100.0 / (t.last_request_input_tokens as f64)),
                    None,
                ),
            );
            let (hit_lbl, hit_cls) = mux::mux_opt_lazy(
                hit_pct,
                |p| {
                    let cls = mux::priority_mux([(p >= 80.0, "is-hit-high"), (p < 60.0, "is-hit-low")], "");
                    (format!("{p:.1}%"), cls)
                },
                || ("--".to_string(), "is-muted"),
            );
            let spd_lbl = mux::mux_opt_lazy(
                t.token_speed_tps(),
                crate::store::format_token_speed_label,
                || "--".to_string(),
            );
            format!(
                r#"<div class="ha-telemetry-strip"><div class="ha-tel-item"><span class="ha-tel-label">模型</span><span class="ha-tel-val" title="{model_esc}">{model_esc}</span></div><div class="ha-tel-item"><span class="ha-tel-label">缓存命中率</span><span class="ha-tel-val {hit_cls} tabular">{hit_lbl}</span></div><div class="ha-tel-item"><span class="ha-tel-label">上下文 / 窗口尺寸</span><span class="ha-tel-val tabular">{} / {win_lbl} ({ctx_pct}%)</span></div><div class="ha-tel-item"><span class="ha-tel-label">单次请求大小</span><span class="ha-tel-val tabular">{single_lbl}</span></div><div class="ha-tel-item"><span class="ha-tel-label">速度 / 步数</span><span class="ha-tel-val tabular">{spd_lbl} · {} 步</span></div></div>"#,
                format_tok_compact(ctx_tok),
                t.step_count,
                model_esc = escape_html(model),
            )
        },
        |_| {
            format!(
                r#"<div class="ha-telemetry-strip"><div class="ha-tel-item"><span class="ha-tel-label">模型</span><span class="ha-tel-val" title="{model_esc}">{model_esc}</span></div><div class="ha-tel-item"><span class="ha-tel-label">缓存命中率</span><span class="ha-tel-val is-muted">--</span></div><div class="ha-tel-item"><span class="ha-tel-label">上下文 / 窗口尺寸</span><span class="ha-tel-val is-muted tabular">0 / {win_lbl} (0%)</span></div><div class="ha-tel-item"><span class="ha-tel-label">单次请求大小</span><span class="ha-tel-val is-muted">尚未发起推理</span></div><div class="ha-tel-item"><span class="ha-tel-label">速度 / 步数</span><span class="ha-tel-val is-muted tabular">-- · 0 步</span></div></div>"#,
                model_esc = escape_html(model),
            )
        },
    )
}

fn render_comm_board(
    store: &UiV2AppStore,
    members: &[&TaskSnapshot],
    sel_node: Option<&TaskSnapshot>,
) -> String {
    let member_ids: std::collections::BTreeSet<&str> = members
        .iter()
        .map(|t| t.task_id.as_str())
        .collect();
    let comm_filter = store.board_comm_filter.as_str();
    let focus_selected = store.folds.is_open("board_comm_focus_selected");
    let collapsed = store.folds.is_open("board_comm_collapsed");
    let expanded = store.folds.is_open("board_comm_expanded");
    let is_related = |e: &crate::store::SwarmBoardNoteEntry, node: Option<&TaskSnapshot>| -> bool {
        node.is_some_and(|n| {
            e.from_task_id.as_deref() == Some(n.task_id.as_str())
                || e.text.contains(&format!("@{}", n.task_id))
                || (!n.title.trim().is_empty() && e.text.contains(&format!("@{}", n.title.trim())))
        })
    };
    let filtered: Vec<&crate::store::SwarmBoardNoteEntry> = store
        .swarm_board_notes
        .iter()
        .rev()
        .filter(|e| {
            e.from_task_id
                .as_deref()
                .is_none_or(|tid| member_ids.contains(tid))
                || store
                    .swarm_board_root_task_id
                    .as_deref()
                    .is_some_and(|rid| member_ids.contains(rid))
        })
        .filter(|e| {
            comm_filter != "coord"
                || e.text.contains('@')
                || crate::wire_tables::is_coord_swarm_board_note_kind(e.kind.as_str())
        })
        .filter(|e| !focus_selected || sel_node.is_none() || is_related(e, sel_node))
        .collect();
    let total_count = filtered.len();
    let visible_slice = mux::mux2(expanded, &filtered[..], &filtered[..filtered.len().min(4)]);
    let hidden_count = total_count.saturating_sub(visible_slice.len());
    let rows_html = mux::mux2_lazy(
        visible_slice.is_empty(),
        (),
        |_| r#"<div class="ha-comm-empty">当前筛选条件下暂无协作发言。</div>"#.to_string(),
        |_| {
            let rows: String = visible_slice
                .iter()
                .map(|entry| {
                    let (kind_lbl, kind_cls) = board_note_kind_meta(&entry.kind);
                    let rel_cls = mux::mux2(is_related(entry, sel_node), " is-related", "");
                    let author_html = mux::mux_opt_lazy(
                        entry.from_task_id.as_deref(),
                        |tid| {
                            format!(
                                r#"<button type="button" class="ha-board-note-author" data-board-jump-node="{}">{}</button>"#,
                                escape_html(tid),
                                escape_html(&entry.from_name),
                            )
                        },
                        || format!(r#"<span class="ha-board-note-author">{}</span>"#, escape_html(&entry.from_name)),
                    );
                    let ts_short: String = entry.ts.chars().take(19).collect();
                    format!(
                        r#"<article class="ha-board-note-row ha-comm-row{rel_cls}"><div class="ha-board-note-meta"><span class="ha-board-note-seq tabular">#{}</span><span class="ha-board-note-kind {kind_cls}">{kind_lbl}</span>{author_html}<span class="ha-board-note-role">{}</span><span class="ha-board-note-ts tabular">{}</span></div><div class="ha-board-note-body">{}</div></article>"#,
                        entry.seq,
                        escape_html(&entry.from_role),
                        escape_html(&ts_short),
                        render_mentions_interactive(&entry.text, members),
                    )
                })
                .collect();
            format!(r#"<div class="ha-board-notes-list">{rows}</div>"#)
        },
    );
    let controls_html = mux::mux2_lazy(
        !collapsed,
        (),
        |_| {
            let all_cls = mux::mux2(comm_filter != "coord", " is-active", "");
            let coord_cls = mux::mux2(comm_filter == "coord", " is-active", "");
            let focus_pill = mux::mux_opt_lazy(
                sel_node,
                |n| {
                    let fcls = mux::mux2(focus_selected, " is-active", "");
                    format!(
                        r#"<button type="button" class="ha-board-notes-filter{fcls}" data-toggle-fold="board_comm_focus_selected">仅看与 {} 相关</button>"#,
                        escape_html(n.title.trim()),
                    )
                },
                String::new,
            );
            format!(
                r#"<button type="button" class="ha-board-notes-filter{all_cls}" data-board-comm-filter="all">全部发言</button><button type="button" class="ha-board-notes-filter{coord_cls}" data-board-comm-filter="coord">仅 @协调与阻塞</button>{focus_pill}"#
            )
        },
        |_| String::new(),
    );
    let collapse_lbl = mux::mux2(collapsed, "展开", "收起");
    let body_html = mux::mux2_lazy(
        collapsed,
        (),
        |_| String::new(),
        |_| {
            let foot_left = mux::mux2_lazy(
                hidden_count > 0 || (expanded && total_count > 4),
                (),
                |_| {
                    let lbl = mux::mux2_owned(
                        expanded,
                        "收起到最新 4 条".to_string(),
                        format!("展开全部 {total_count} 条发言（还有 {hidden_count} 条）"),
                    );
                    format!(
                        r#"<button type="button" class="ha-notes-expand-btn" data-toggle-fold="board_comm_expanded">{lbl}</button>"#
                    )
                },
                |_| format!(r#"<span>共 {total_count} 条协作记录</span>"#),
            );
            format!(
                r#"{rows_html}<div class="ha-comm-foot">{foot_left}<span>只读协作时间线 · 点击发言人或 @成员 可直达其独立卡片</span></div>"#
            )
        },
    );
    format!(
        r#"<section class="ha-board-notes-panel ha-comm-board" data-board-notes="panel" aria-label="团队沟通发言板"><header class="ha-board-notes-head"><div class="ha-board-notes-title">团队沟通发言板<span class="ha-board-notes-count tabular">{total_count}</span><span class="ha-comm-sub">Lead 与全员实时协作发言（只读）</span></div><div class="ha-comm-controls">{controls_html}<button type="button" class="ha-board-notes-filter" data-toggle-fold="board_comm_collapsed">{collapse_lbl}</button></div></header>{body_html}</section>"#
    )
}

fn render_standalone_member_card(
    store: &UiV2AppStore,
    task: &TaskSnapshot,
    members: &[&TaskSnapshot],
    by_id: &BTreeMap<&str, &TaskSnapshot>,
    sel_node: Option<&TaskSnapshot>,
) -> String {
    let tid = escape_html(&task.task_id);
    let is_sel = sel_node.is_some_and(|n| n.task_id == task.task_id);
    let sel_cls = mux::mux2(is_sel, " is-selected", "");
    let role = escape_html(resolve_task_role_badge(task).1);
    let rt = store.task_runtime_status.get(&task.task_id).copied();
    let dot_cls = task_effective_dot_css_class(task, rt);
    let status_lbl = escape_html(task_effective_status_short_label(task, rt));
    let (done, total) = task_plan_progress(task);
    let (eff_done, eff_total, pct) = mux::mux2(
        total > 0,
        (done, total, done.saturating_mul(100) / total.max(1)),
        {
            let d = usize::from(classify_board_lane_bucket(task) == BoardLaneBucket::Done);
            (d, 1, d.saturating_mul(100))
        },
    );
    let can_stop = is_task_currently_active(task) || store.is_task_board_live_working(task);
    let stop_btn = mux::mux2_lazy(
        can_stop,
        (),
        |_| format!(r#"<button type="button" class="ha-btn-sm ha-btn-danger" data-bop="task:{tid}:stop">停止</button>"#),
        |_| String::new(),
    );
    let scope_html = mux::mux2_lazy(
        task.write_scope.is_empty(),
        (),
        |_| r#"<span class="ha-node-scope is-readonly">只读探测</span>"#.to_string(),
        |_| {
            task.write_scope
                .iter()
                .map(|p| format!(r#"<span class="ha-mono-path">{}</span>"#, escape_html(p)))
                .collect()
        },
    );
    let (wait_txt, is_blk) = task_wait_or_blocker_text(task, by_id, store);
    let wait_html = mux::mux2_lazy(
        wait_txt.is_empty(),
        (),
        |_| String::new(),
        |_| {
            let wcls = mux::mux2(is_blk, "ha-node-wait is-blocker", "ha-node-wait");
            format!(r#"<span class="{wcls}">{}</span>"#, escape_html(&wait_txt))
        },
    );
    let headline = escape_html(&board_desc_text(task));
    let notes_only = store.folds.is_open("board_notes_only");
    let authored: Vec<&crate::store::SwarmBoardNoteEntry> = store
        .swarm_board_notes
        .iter()
        .rev()
        .filter(|e| e.from_task_id.as_deref() == Some(task.task_id.as_str()))
        .filter(|e| !notes_only || e.kind.eq_ignore_ascii_case("note"))
        .collect();
    let fold_key = format!("board_card_notes:{}", task.task_id);
    let is_expanded = store.folds.is_open(&fold_key);
    let visible = mux::mux2(is_expanded, &authored[..], &authored[..authored.len().min(2)]);
    let hidden = authored.len().saturating_sub(visible.len());
    let mention_tag = format!("@{}", task.task_id);
    let mut mention_authors: Vec<(&str, &str)> = Vec::new();
    store.swarm_board_notes.iter().for_each(|e| {
        let from_other = e.from_task_id.as_deref().filter(|fid| *fid != task.task_id.as_str());
        let matched = e.text.contains(&mention_tag);
        mux::mux2_lazy(
            matched && from_other.is_some(),
            from_other,
            |opt_fid| {
                let fid = opt_fid.unwrap();
                let dup = mention_authors.iter().any(|(id, _)| *id == fid);
                mux::mux2_lazy(
                    !dup,
                    (),
                    |_| mention_authors.push((fid, e.from_name.as_str())),
                    |_| (),
                );
            },
            |_| (),
        );
    });
    let mentioned_pills: String = mention_authors
        .iter()
        .map(|(fid, fname)| {
            format!(
                r#"<button type="button" class="ha-mentioned-pill" data-board-jump-node="{}">被 @{} 提及</button>"#,
                escape_html(fid),
                escape_html(fname),
            )
        })
        .collect();
    let notes_rows = mux::mux2_lazy(
        visible.is_empty(),
        (),
        |_| {
            let msg = mux::mux2(notes_only, "该成员暂无「笔记」类型记录", "暂无笔记记录");
            format!(r#"<div class="ha-card-notes-empty">{msg}</div>"#)
        },
        |_| {
            visible
                .iter()
                .map(|m| {
                    let (klbl, kcls) = board_note_kind_meta(&m.kind);
                    let ts: String = m.ts.chars().take(19).collect();
                    format!(
                        r#"<div class="ha-card-note-row"><div class="ha-note-head"><span class="ha-board-note-kind {kcls}">{klbl}</span><span class="ha-board-note-ts tabular">{}</span></div><div class="ha-board-note-body">{}</div></div>"#,
                        escape_html(&ts),
                        render_mentions_interactive(&m.text, members),
                    )
                })
                .collect()
        },
    );
    let expand_btn = mux::mux2_lazy(
        authored.len() > 2,
        (),
        |_| {
            let lbl = mux::mux2_owned(
                is_expanded,
                "收起笔记".to_string(),
                format!("展开全部 {} 条（还有 {hidden} 条）", authored.len()),
            );
            format!(
                r#"<button type="button" class="ha-notes-expand-btn" data-toggle-fold="{}">{lbl}</button>"#,
                escape_html(&fold_key),
            )
        },
        |_| String::new(),
    );
    let fill_mod = mux::priority_mux(
        [
            (is_blk, "is-blocked"),
            (classify_board_lane_bucket(task) == BoardLaneBucket::Done, "is-done"),
            (store.is_task_board_live_working(task), "is-running"),
        ],
        "is-waiting",
    );
    let policy = crate::wire_tables::resolve_ui_presentation_policy(store.debug_mode);
    let telemetry_html = mux::mux2_lazy(
        policy.show_board_member_telemetry,
        (),
        |_| render_member_telemetry_strip(store, &task.task_id),
        |_| String::new(),
    );
    format!(
        r#"<article class="ha-member-card{sel_cls}" id="ha-member-card-{tid}"><div class="ha-mc-head"><div class="ha-mc-ident"><span class="ha-role-badge">{role}</span><button type="button" class="ha-mc-name-btn" data-board-node="{tid}">{}</button><span class="ha-node-status"><span class="dot {dot_cls}" aria-hidden="true"></span>{status_lbl}</span></div><div class="ha-mc-right"><div class="ha-mc-progress"><div class="ha-progress-track"><div class="ha-progress-fill {fill_mod}" style="width:{pct}%"></div></div><span class="ha-progress-label tabular">{eff_done}/{eff_total} · {pct}%</span></div><div class="ha-mc-actions"><button type="button" class="ha-btn-sm" data-drill-task="{tid}">查看轨迹</button>{stop_btn}</div></div></div>{telemetry_html}<div class="ha-mc-context"><div class="ha-mc-meta-row">{scope_html}{wait_html}</div><div class="ha-mc-headline">{headline}</div></div><div class="ha-card-notes"><div class="ha-card-notes-head"><div class="ha-card-notes-title-wrap"><span class="ha-card-notes-title">Board 笔记（{}）</span>{mentioned_pills}</div></div>{notes_rows}{expand_btn}</div></article>"#,
        escape_html(task.title.trim()),
        authored.len(),
    )
}

fn render_board_layer2_control(
    store: &UiV2AppStore,
    root: &TaskSnapshot,
    members: &[&TaskSnapshot],
) -> String {
    let by_id: BTreeMap<&str, &TaskSnapshot> = members
        .iter()
        .map(|t| (t.task_id.as_str(), *t))
        .collect();
    let sel_node = store
        .board_selected_node_id
        .as_deref()
        .and_then(|nid| by_id.get(nid).copied());
    let (org_text, _, _, _) = tree_org_summary(store, members);
    let pname = store.project_display_name(root.project_id.as_deref(), root.agent_key.as_deref());
    let cwd_html = mux::mux_opt_lazy(
        root.workspace_cwd.as_deref().filter(|s| !s.trim().is_empty()),
        |cwd| format!(r#"<span class="ha-mono-path">{}</span>"#, escape_html(cwd)),
        String::new,
    );
    let comm_html = render_comm_board(store, members, sel_node);
    let dag_html = render_shared_dag_html(
        store,
        &root.task_id,
        members,
        sel_node.map(|n| n.task_id.as_str()),
        "data-board-node",
    );
    let dag_sub = mux::mux_opt_lazy(
        sel_node,
        |n| format!("已聚焦：{}（再次点击取消）", n.title.trim()),
        || "点击任意节点可高亮连线并定位到下方对应成员卡片".to_string(),
    );
    let only_sel = store.folds.is_open("board_only_selected_card");
    let notes_only = store.folds.is_open("board_notes_only");
    let displayed_vec: Vec<&TaskSnapshot> = mux::mux2_lazy(
        only_sel && sel_node.is_some(),
        (),
        |_| sel_node.into_iter().collect(),
        |_| members.to_vec(),
    );
    let member_cards_html: String = displayed_vec
        .iter()
        .map(|t| render_standalone_member_card(store, t, members, &by_id, sel_node))
        .collect();
    let sel_controls = mux::mux_opt_lazy(
        sel_node,
        |n| {
            let ocls = mux::mux2(only_sel, " is-active", "");
            let olbl = mux::mux2(only_sel, "显示全部", "仅看此人");
            format!(
                r#"<button type="button" class="ha-board-notes-filter{ocls}" data-toggle-fold="board_only_selected_card">{olbl}</button><button type="button" class="ha-focus-pill" data-board-clear-node="1">聚焦: {} ×</button>"#,
                escape_html(n.title.trim()),
            )
        },
        String::new,
    );
    let all_n_cls = mux::mux2(!notes_only, " is-active", "");
    let only_n_cls = mux::mux2(notes_only, " is-active", "");
    format!(
        r#"<div class="ha-board-page"><div class="ha-breadcrumb-bar"><div class="ha-crumb-left"><button type="button" class="ha-btn-sm" data-board-back="1">← 返回任务总控板</button><span class="ha-proj-chip">{}</span><span class="ha-crumb-title">{}</span></div><div class="ha-crumb-meta"><span class="ha-org-pill">{org_text}</span>{cwd_html}</div></div>{comm_html}<section class="ha-dag-panel"><header class="ha-dag-panel-head"><div class="ha-dag-panel-title-wrap"><span class="ha-dag-panel-title">组织与依赖 DAG 拓扑图</span><span class="ha-dag-panel-sub">{}</span></div><div class="ha-dag-legend"><span class="ha-legend-item"><svg width="24" height="10" aria-hidden="true"><line x1="0" y1="5" x2="24" y2="5" stroke="var(--text-muted)" stroke-width="1.6"></line></svg>父子派发</span><span class="ha-legend-item"><svg width="26" height="10" aria-hidden="true"><line x1="0" y1="5" x2="20" y2="5" stroke="var(--status-warning)" stroke-width="1.6" stroke-dasharray="4 3"></line><polygon points="19,1.5 26,5 19,8.5" fill="var(--status-warning)"></polygon></svg>dependsOn 依赖</span></div></header>{dag_html}</section><section class="ha-members-section"><div class="ha-members-toolbar"><div class="ha-members-title-wrap"><span class="ha-members-title">成员卡片与笔记</span><span class="ha-board-notes-count tabular">{}</span><span class="ha-dag-panel-sub">每个成员独立一张卡片 · 内含请求遥测与 Board 笔记（只读）</span></div><div class="ha-comm-controls"><button type="button" class="ha-board-notes-filter{all_n_cls}" data-toggle-fold="board_notes_only">全部动态</button><button type="button" class="ha-board-notes-filter{only_n_cls}" data-toggle-fold="board_notes_only">仅笔记</button>{sel_controls}</div></div><div class="ha-member-cards">{member_cards_html}</div></section></div>"#,
        escape_html(&pname),
        escape_html(root.title.trim()),
        escape_html(&dag_sub),
        displayed_vec.len(),
    )
}

pub(crate) fn render_embedded_board_panel(store: &UiV2AppStore) -> String {
    render_board_panel(store, &scoped_tasks_for_panel(store))
}

fn render_board_roster_card(
    store: &UiV2AppStore,
    task: &TaskSnapshot,
    by_id: &BTreeMap<&str, &TaskSnapshot>,
    show_project_chip: bool,
) -> String {
    let tid = escape_html(&task.task_id);
    let rt = store.task_runtime_status.get(&task.task_id).copied();
    let dot_cls = task_effective_dot_css_class(task, rt);
    let status_lbl = escape_html(task_effective_status_short_label(task, rt));
    let (_, role_raw) = resolve_task_role_badge(task);
    let role_lbl = escape_html(role_raw);
    let alias_raw = task
        .subagent_role
        .map(crate::wire_tables::subagent_role_alias)
        .or_else(|| {
            task.agent_key
                .as_deref()
                .and_then(|ak| ak.rsplit(':').next())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(role_raw);
    let alias_lbl = escape_html(&format!("@{alias_raw}"));
    let title_lbl = escape_html(task.title.trim());
    let issuer_opt = task
        .parent_task_id
        .as_deref()
        .and_then(|pid| by_id.get(pid).copied())
        .map(|parent| {
            let p_title: String = parent.title.trim().chars().take(18).collect();
            mux::mux2_owned(
                p_title.is_empty(),
                resolve_task_role_badge(parent).1.to_string(),
                p_title,
            )
        })
        .or_else(|| {
            task.creator_id
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.is_empty() && !c.eq_ignore_ascii_case("user"))
                .map(|c| {
                    let short = c.rsplit(':').next().unwrap_or(c);
                    short.to_string()
                })
        });
    let issuer_html = mux::mux_opt_lazy(
        issuer_opt,
        |iss| format!(r#"<span class="ha-sb-issuer">← @{}</span>"#, escape_html(&iss)),
        String::new,
    );
    let proj_chip = mux::mux2_lazy(
        show_project_chip,
        (),
        |_| {
            let pname =
                store.project_display_name(task.project_id.as_deref(), task.agent_key.as_deref());
            format!(r#"<span class="ha-proj-chip">{}</span>"#, escape_html(&pname))
        },
        |_| String::new(),
    );
    let (done_s, tot_s) = task_plan_progress(task);
    let prog_html = mux::mux2_lazy(
        tot_s > 0,
        (),
        |_| format!(r#"<span class="ha-sb-prog tabular">{done_s}/{tot_s}</span>"#),
        |_| String::new(),
    );
    let latest_note = store.swarm_board_latest_by_task.get(&task.task_id);
    let note_html = mux::mux_opt_lazy(
        latest_note.filter(|n| !n.text.trim().is_empty()),
        |note| {
            let clipped: String = note.text.trim().chars().take(72).collect();
            let (tag_lbl, _) = board_note_kind_meta(&note.kind);
            format!(
                r#"<div class="ha-board-card-note"><span class="ha-board-note-tag">{tag_lbl}</span><span>{}</span></div>"#,
                escape_html(&clipped),
            )
        },
        String::new,
    );
    let (wait_txt, is_blk) = task_wait_or_blocker_text(task, by_id, store);
    let wait_html = mux::mux2_lazy(
        wait_txt.is_empty(),
        (),
        |_| String::new(),
        |_| {
            let wcls = mux::mux2(is_blk, "ha-sb-wait is-blocker", "ha-sb-wait");
            format!(r#"<div class="{wcls}">{}</div>"#, escape_html(&wait_txt))
        },
    );
    let policy = crate::wire_tables::resolve_ui_presentation_policy(store.debug_mode);
    let root_tid = escape_html(task_tree_root_id(task, by_id));
    let dag_link_html = mux::mux2_lazy(
        policy.show_board_member_telemetry,
        (),
        |_| format!(r#"<button type="button" class="ha-sb-dag-link" data-board-root="{root_tid}">拓扑 ›</button>"#),
        |_| String::new(),
    );
    format!(
        r#"<div class="ha-sb-roster-card" data-roster-task="{tid}"><button type="button" class="ha-sb-card-main" data-drill-task="{tid}"><div class="ha-sb-card-head"><span class="ha-sb-alias-wrap"><span class="dot {dot_cls}" aria-hidden="true"></span><span class="ha-sb-alias">{alias_lbl}</span><span class="ha-role-badge">{role_lbl}</span>{proj_chip}</span><span class="ha-sb-status">{status_lbl}</span></div><div class="ha-sb-card-title">{title_lbl}</div>{wait_html}{note_html}</button><div class="ha-sb-card-foot"><span class="ha-sb-foot-left">{issuer_html}{prog_html}</span>{dag_link_html}</div></div>"#
    )
}

fn extract_board_mentions(text: &str) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    text.split('@').skip(1).for_each(|seg| {
        let tok: String = seg
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':'))
            .collect();
        let clean = tok.trim();
        let dup = seen.iter().any(|x| x.eq_ignore_ascii_case(clean));
        mux::mux2_lazy(
            !clean.is_empty() && !dup,
            (),
            |_| seen.push(clean.to_string()),
            |_| (),
        );
    });
    seen
}

fn extract_board_ticket_pill(text: &str) -> Option<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .find(|tok| {
            let up = tok.to_ascii_uppercase();
            (up.starts_with("TKT-") || up.starts_with("BUG-") || up.starts_with("FEAT-"))
                && tok.len() >= 5
        })
        .map(str::to_string)
}

fn is_mention_for_me(mentions: &[String], active_agent_key: &str) -> bool {
    let active_role = active_agent_key
        .rsplit(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    mentions.iter().any(|m| {
        let low = m.to_ascii_lowercase();
        low == "user"
            || low == "human"
            || low == "coordinator"
            || low == "ceo"
            || low == "all"
            || m == "我"
            || (!active_role.is_empty() && low == active_role)
            || low == active_agent_key.to_ascii_lowercase()
    })
}

fn render_scoped_board_message_row(
    entry: &crate::store::SwarmBoardNoteEntry,
    members: &[&TaskSnapshot],
    active_agent_key: &str,
) -> String {
    let (kind_lbl, kind_cls, is_assign_done) = board_note_kind_meta_full(&entry.kind);
    let mentions = extract_board_mentions(&entry.text);
    let mentions_me = is_mention_for_me(&mentions, active_agent_key);
    let ad_flag = mux::mux2(is_assign_done, "1", "0");
    let me_flag = mux::mux2(mentions_me, "1", "0");
    let author_html = mux::mux_opt_lazy(
        entry.from_task_id.as_deref(),
        |tid| {
            format!(
                r#"<button type="button" class="ha-sb-msg-author" data-drill-task="{}">{}</button>"#,
                escape_html(tid),
                escape_html(&entry.from_name),
            )
        },
        || {
            format!(
                r#"<span class="ha-sb-msg-author">{}</span>"#,
                escape_html(&entry.from_name),
            )
        },
    );
    let arrow_mentions = mux::mux2_lazy(
        mentions.is_empty(),
        (),
        |_| String::new(),
        |_| {
            let joined: String = mentions
                .iter()
                .map(|m| format!("@{m}"))
                .collect::<Vec<_>>()
                .join(" ");
            format!(
                r#"<span class="ha-sb-msg-arrow">→</span><span class="ha-sb-msg-targets">{}</span>"#,
                escape_html(&joined),
            )
        },
    );
    let ticket_html = mux::mux_opt_lazy(
        extract_board_ticket_pill(&entry.text),
        |tid| format!(r#"<span class="ha-sb-ticket-pill tabular">{}</span>"#, escape_html(&tid)),
        String::new,
    );
    let ts_short: String = entry.ts.chars().take(19).collect();
    format!(
        r#"<article class="ha-sb-msg-row" data-msg-kind="{}" data-msg-assign-done="{ad_flag}" data-msg-mentions-me="{me_flag}"><div class="ha-sb-msg-meta"><span class="ha-sb-msg-seq tabular">[#{}]</span><div class="ha-sb-msg-route">{author_html}{arrow_mentions}</div><span class="ha-board-note-kind {kind_cls}">{kind_lbl}</span>{ticket_html}<span class="ha-sb-msg-ts tabular">{}</span></div><div class="ha-sb-msg-body">{}</div></article>"#,
        escape_html(&entry.kind),
        entry.seq,
        escape_html(&ts_short),
        render_mentions_interactive(&entry.text, members),
    )
}

fn render_board_panel(store: &UiV2AppStore, scoped_tasks: &[&TaskSnapshot]) -> String {
    let is_global = is_global_panel_scope(store);
    let active_filter = mux::mux2(is_global, store.board_project_filter.trim(), "");
    let filtered_tasks: Vec<&TaskSnapshot> = scoped_tasks
        .iter()
        .copied()
        .filter(|t| active_filter.is_empty() || store.task_belongs_to_project(t, active_filter))
        .collect();
    let groups = build_scoped_root_groups(&filtered_tasks);
    let selected_root = store.board_selected_root_task_id.as_deref().and_then(|rid| {
        groups.iter().find(|(root, members)| {
            root.task_id == rid || members.iter().any(|m| m.task_id == rid)
        })
    });
    mux::mux_opt_lazy(
        selected_root,
        |(root, members)| render_board_layer2_control(store, root, members),
        || {
            let by_id: BTreeMap<&str, &TaskSnapshot> = filtered_tasks
                .iter()
                .map(|t| (t.task_id.as_str(), *t))
                .collect();
            let mut active_holders: Vec<&TaskSnapshot> = Vec::new();
            let mut done_holders: Vec<&TaskSnapshot> = Vec::new();
            filtered_tasks.iter().copied().for_each(|t| {
                let bucket = classify_board_lane_bucket(t);
                mux::mux2_lazy(
                    bucket == BoardLaneBucket::Done,
                    (&mut done_holders, t),
                    |(d, task)| d.push(task),
                    |(_, _)| active_holders.push(t),
                );
            });
            active_holders.sort_by_key(|t| {
                let b = classify_board_lane_bucket(t);
                let pri = mux::priority_mux(
                    [
                        (b == BoardLaneBucket::Attention, 0u8),
                        (store.is_task_board_live_working(t) || b == BoardLaneBucket::Running, 1u8),
                    ],
                    2u8,
                );
                (pri, std::cmp::Reverse(t.updated_at.clone()), t.task_id.clone())
            });
            let running_count = filtered_tasks
                .iter()
                .filter(|t| store.is_task_board_live_working(t))
                .count();
            let waiting_count = active_holders
                .iter()
                .filter(|t| !store.is_task_board_live_working(t))
                .count();
            let done_count = done_holders.len();

            let scope_label = mux::mux2_owned(
                is_global,
                mux::mux2_owned(
                    active_filter.is_empty(),
                    "全部项目 · CEO 全局总控".to_string(),
                    format!(
                        "{} · 全局筛选",
                        store.project_display_name(Some(active_filter), None)
                    ),
                ),
                store.project_display_name(Some(&store.active_project_id), None),
            );
            let proj_filter_bar = mux::mux2_lazy(
                is_global,
                (),
                |_| {
                    let mut proj_ids: std::collections::BTreeSet<String> =
                        std::collections::BTreeSet::new();
                    scoped_tasks.iter().for_each(|t| {
                        t.project_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty() && *s != "global")
                            .into_iter()
                            .for_each(|pid| {
                                proj_ids.insert(pid.to_string());
                            });
                    });
                    let all_cls = mux::mux2(active_filter.is_empty(), " is-active", "");
                    let chips: String = proj_ids
                        .iter()
                        .map(|pid| {
                            let cls = mux::mux2(active_filter == pid.as_str(), " is-active", "");
                            let pname = store.project_display_name(Some(pid), None);
                            format!(
                                r#"<button type="button" class="ha-board-notes-filter{cls}" data-board-proj="{}">{}</button>"#,
                                escape_html(pid),
                                escape_html(&pname),
                            )
                        })
                        .collect();
                    format!(
                        r#"<div class="ha-board-proj-filters"><button type="button" class="ha-board-notes-filter{all_cls}" data-board-proj="all">全部项目</button>{chips}</div>"#
                    )
                },
                |_| String::new(),
            );

            // Section 1: Compact Roster & Open Tickets Strip
            let active_cards: String = active_holders
                .iter()
                .map(|t| render_board_roster_card(store, t, &by_id, is_global))
                .collect();
            let done_open = store.folds.is_open("board_done_open");
            let done_section = mux::mux2_lazy(
                done_holders.is_empty(),
                (),
                |_| String::new(),
                |_| {
                    let glyph = mux::mux2(done_open, "▾", "▸");
                    let done_grid = mux::mux2_lazy(
                        done_open,
                        (),
                        |_| {
                            let cards: String = done_holders
                                .iter()
                                .map(|t| render_board_roster_card(store, t, &by_id, is_global))
                                .collect();
                            format!(r#"<div class="ha-sb-roster-grid is-done">{cards}</div>"#)
                        },
                        |_| String::new(),
                    );
                    format!(
                        r#"<div class="ha-sb-done-fold"><button type="button" class="ha-sb-done-toggle" data-toggle-fold="board_done_open" aria-expanded="{done_open}"><span>{glyph}</span><span>已完成任务（{done_count}）</span></button>{done_grid}</div>"#
                    )
                },
            );
            let roster_body = mux::mux2_lazy(
                active_holders.is_empty(),
                (),
                |_| render_empty_lane_notice("当前无进行中成员或待办工单"),
                |_| format!(r#"<div class="ha-sb-roster-grid">{active_cards}</div>"#),
            );
            let roster_section = format!(
                r#"<section class="ha-sb-roster-section" aria-label="活跃成员与工单"><header class="ha-sb-section-head"><span class="ha-sb-section-title">活跃成员与工单</span><span class="ha-board-notes-count tabular">{}</span></header>{roster_body}{done_section}</section>"#,
                active_holders.len(),
            );

            // Section 2: Filter Pill Bar (SSOT from wire_tables::BOARD_STREAM_FILTER_PILLS)
            let init_filter =
                crate::wire_tables::parse_board_stream_filter_wire(store.board_comm_filter.as_str());
            let pills_html: String = crate::wire_tables::BOARD_STREAM_FILTER_PILLS
                .iter()
                .map(|(key, label, kind)| {
                    let is_act = *kind == init_filter;
                    let cls = mux::mux2(is_act, "ha-sb-filter-pill is-active", "ha-sb-filter-pill");
                    let aria = mux::mux2(is_act, "true", "false");
                    format!(
                        r#"<button type="button" class="{cls}" data-board-stream-filter="{key}" aria-pressed="{aria}">{label}</button>"#
                    )
                })
                .collect();
            let filter_bar = format!(
                r#"<div class="ha-sb-filter-bar" role="group" aria-label="消息筛选">{pills_html}</div>"#
            );

            // Section 3: Chronological @mention Message Stream
            let member_ids: std::collections::BTreeSet<&str> = filtered_tasks
                .iter()
                .map(|t| t.task_id.as_str())
                .collect();
            let scoped_msgs: Vec<&crate::store::SwarmBoardNoteEntry> = store
                .swarm_board_notes
                .iter()
                .filter(|e| {
                    active_filter.is_empty()
                        || e.from_task_id
                            .as_deref()
                            .is_none_or(|tid| member_ids.contains(tid))
                })
                .collect();
            let msg_count = scoped_msgs.len();
            let stream_body = mux::mux2_lazy(
                scoped_msgs.is_empty(),
                (),
                |_| {
                    r#"<div class="ha-sb-stream-empty">暂无协作消息。当主控与 Worker 委派任务、汇报交付、记录阻塞或在下方直接发言时，消息会按时间顺序实时出现在这里。</div>"#
                        .to_string()
                },
                |_| {
                    let rows: String = scoped_msgs
                        .iter()
                        .map(|e| {
                            render_scoped_board_message_row(
                                e,
                                &filtered_tasks,
                                &store.active_agent_key,
                            )
                        })
                        .collect();
                    format!(
                        r#"<div class="ha-sb-stream-list" data-active-filter="{}">{rows}<div class="ha-sb-stream-empty ha-sb-filter-empty" hidden>当前筛选条件下暂无匹配消息</div></div>"#,
                        mux::mux2(
                            init_filter == crate::wire_tables::BoardStreamFilterWire::AssignDone,
                            "assign_done",
                            mux::mux2(
                                init_filter
                                    == crate::wire_tables::BoardStreamFilterWire::MentionsMe,
                                "mentions_me",
                                "all",
                            ),
                        ),
                    )
                },
            );
            let stream_section = format!(
                r#"<section class="ha-sb-stream-section" data-board-notes="panel" aria-label="协作消息流"><header class="ha-sb-section-head"><span class="ha-sb-section-title">协作消息流</span><span class="ha-board-notes-count tabular">{msg_count}</span>{filter_bar}</header>{stream_body}</section>"#
            );

            // Section 4: Quick Board Post Bar
            let target_pid = mux::mux2(
                is_global,
                active_filter,
                store.active_project_id.trim(),
            );
            let root_tid = store
                .swarm_board_root_task_id
                .as_deref()
                .or_else(|| groups.first().map(|(r, _)| r.task_id.as_str()))
                .unwrap_or("");
            let post_bar = mux::mux2_lazy(
                target_pid.is_empty(),
                (),
                |_| {
                    r#"<div class="ha-sb-post-bar is-disabled"><span class="ha-sb-post-hint">请先在上方筛选或进入具体项目后再发布 Board 消息</span></div>"#
                        .to_string()
                },
                |_| {
                    let pid_esc = escape_html(target_pid);
                    let rid_esc = escape_html(root_tid);
                    format!(
                        r#"<div class="ha-sb-post-bar"><input type="text" class="ha-sb-post-input" data-swarm-board-post-input="1" data-project-id="{pid_esc}" data-root-task-id="{rid_esc}" placeholder="向当前 Board 发言，使用 @别名 提及成员…" autocomplete="off" /><button type="button" class="ha-sb-post-btn" data-swarm-board-post="1" data-project-id="{pid_esc}" data-root-task-id="{rid_esc}">发送</button></div><div class="ha-sb-post-error" hidden></div>"#
                    )
                },
            );

            let is_dag_subview =
                crate::wire_tables::normalize_board_subview(&store.board_subview) == "dag";
            let list_cls = mux::mux2(!is_dag_subview, "ha-board-subtab is-active", "ha-board-subtab");
            let dag_cls = mux::mux2(is_dag_subview, "ha-board-subtab is-active", "ha-board-subtab");
            let list_aria = mux::mux2(!is_dag_subview, "true", "false");
            let dag_aria = mux::mux2(is_dag_subview, "true", "false");
            let subtabs_html = format!(
                r#"<div class="ha-board-subtabs" role="tablist" aria-label="Board 视图"><button type="button" class="{list_cls}" data-board-subview="list" role="tab" aria-selected="{list_aria}">进度列表</button><button type="button" class="{dag_cls}" data-board-subview="dag" role="tab" aria-selected="{dag_aria}">DAG 编排图</button></div>"#,
            );
            let board_body_html = mux::mux2_lazy(
                is_dag_subview,
                (),
                |_| {
                    mux::mux2_lazy(
                        groups.is_empty(),
                        (),
                        |_| render_empty_lane_notice("当前项目暂无编排任务图"),
                        |_| {
                            groups
                                .iter()
                                .map(|(root, members)| {
                                    let dag_svg = render_shared_dag_html(
                                        store,
                                        &root.task_id,
                                        members,
                                        store.board_selected_node_id.as_deref(),
                                        "data-drill-task",
                                    );
                                    format!(
                                        r#"<section class="ha-dag-panel"><header class="ha-dag-panel-head"><div class="ha-dag-panel-title-wrap"><span class="ha-dag-panel-title">{}</span><span class="ha-dag-panel-sub">点击节点查看详情</span></div></header>{dag_svg}</section>"#,
                                        escape_html(root.title.trim()),
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join("")
                        },
                    )
                },
                |_| format!(r#"{roster_section}{stream_section}{post_bar}"#),
            );
            format!(
                r#"<div class="ha-board-page ha-scoped-board" data-scoped-board="1"><header class="ha-board-head"><div><div class="ha-board-title">Board</div><div class="ha-board-sub">{}</div></div><div class="ha-board-stats"><span class="ha-board-stat"><span class="dot live" aria-hidden="true"></span>运行中 <b>{running_count}</b></span><span class="ha-board-stat"><span class="dot wait" aria-hidden="true"></span>等待 <b>{waiting_count}</b></span><span class="ha-board-stat"><span class="dot done" aria-hidden="true"></span>已完成 <b>{done_count}</b></span><span class="ha-board-stat">消息 <b>{msg_count}</b></span></div></header>{subtabs_html}{proj_filter_bar}{board_body_html}</div>"#,
                escape_html(&scope_label),
            )
        },
    )
}

const BOARD_NOTE_KIND_META: &[(&str, &str, &str, bool)] = &[
    ("assign", "委派", "is-handoff", true),
    ("delegate", "委派", "is-handoff", false),
    ("brief", "委派", "is-handoff", false),
    ("handoff", "委派", "is-handoff", false),
    ("done", "交付", "is-progress", true),
    ("delivery", "交付", "is-progress", false),
    ("deliverable", "交付", "is-progress", false),
    ("review_ok", "交付", "is-progress", false),
    ("completed", "交付", "is-progress", false),
    ("progress", "交付", "is-progress", false),
    ("blocker", "阻塞", "is-blocker", false),
    ("blocked", "阻塞", "is-blocker", false),
    ("error", "阻塞", "is-blocker", false),
    ("failed", "阻塞", "is-blocker", false),
    ("note", "讨论", "is-note", false),
    ("discussion", "讨论", "is-note", false),
    ("question", "讨论", "is-question", false),
    ("status", "讨论", "is-status", false),
];

fn board_note_kind_meta_full(kind: &str) -> (&'static str, &'static str, bool) {
    let key = kind.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(BOARD_NOTE_KIND_META, |(k, _, _, _)| *k == key.as_str())
        .ok()
        .flatten()
        .map(|(_, lbl, cls, ad)| (*lbl, *cls, *ad))
        .unwrap_or(("讨论", "is-note", false))
}

fn board_note_kind_meta(kind: &str) -> (&'static str, &'static str) {
    let (lbl, cls, _) = board_note_kind_meta_full(kind);
    (lbl, cls)
}

fn render_history_panel(store: &UiV2AppStore, scoped_tasks: &[&TaskSnapshot]) -> String {
    let hist_tasks: Vec<&TaskSnapshot> = scoped_tasks
        .iter()
        .copied()
        .filter(|t| !t.archived && classify_task_timeline_bucket(t) == TaskTimelineBucket::History)
        .collect();
    let mut out = String::from(
        r#"<div class="ws-panel-top-bar ha-history-panel-bar"><button type="button" class="v2-settings-back-btn" data-center-tab="session" data-goto-panel="session">← 收起并返回对话</button></div>"#,
    );
    out.push_str(&mux::mux2_lazy(
        hist_tasks.is_empty(),
        (),
        |_| render_empty_group_notice("当前作用域暂无已完成任务历史"),
        |_| {
            mux::mux2_lazy(
                is_global_panel_scope(store),
                (),
                |_| {
                    let mut grouped: BTreeMap<String, Vec<&TaskSnapshot>> = BTreeMap::new();
                    for t in &hist_tasks {
                        let pname = store
                            .project_display_name(t.project_id.as_deref(), t.agent_key.as_deref());
                        grouped.entry(pname).or_default().push(*t);
                    }
                    let mut grouped_out = String::new();
                    for (pname, group_tasks) in grouped {
                        let tree = build_task_tree_nodes(&group_tasks);
                        grouped_out.push_str(&format!(
                            r#"<div class="hist-group-head"><span>{}</span><span style="color:var(--text-2);">{}</span></div>"#,
                            escape_html(&pname),
                            tree.len()
                        ));
                        for node in &tree {
                            grouped_out.push_str(&render_history_task_tree_item_html(node, &store.folds));
                        }
                    }
                    grouped_out
                },
                |_| {
                    let tree = build_task_tree_nodes(&hist_tasks);
                    let mut body = format!(
                        r#"<div class="hist-group-head"><span>已完成任务</span><span style="color:var(--text-2);">{}</span></div>"#,
                        tree.len()
                    );
                    for node in &tree {
                        body.push_str(&render_history_task_tree_item_html(node, &store.folds));
                    }
                    body
                },
            )
        },
    ));
    out
}

fn render_graph_panel(store: &UiV2AppStore, scoped_tasks: &[&TaskSnapshot]) -> String {
    let mut out = render_sec_label(
        &format!("共享 DAG 执行拓扑（parentTaskId + dependsOn · {} 节点）", scoped_tasks.len()),
        "DAG",
    );
    out.push_str(&mux::mux2_lazy(
        scoped_tasks.is_empty(),
        scoped_tasks,
        |_| render_empty_group_notice("当前作用域暂无委派任务节点"),
        |scoped| {
            let groups = build_scoped_root_groups(scoped);
            let (online_groups, offline_groups): (
                Vec<(&TaskSnapshot, Vec<&TaskSnapshot>)>,
                Vec<(&TaskSnapshot, Vec<&TaskSnapshot>)>,
            ) = groups.into_iter().partition(|(root, members)| {
                classify_root_group_bucket(store, root, members) != BoardLaneBucket::Done
            });
            let total_offline: usize = offline_groups.iter().map(|(_, m)| m.len()).sum();
            let online_html: String = mux::mux2_lazy(
                online_groups.is_empty(),
                (),
                |_| render_empty_group_notice("当前没有在线运行中的任务 DAG · 已完成任务已折叠在下方"),
                |_| {
                    online_groups
                        .iter()
                        .map(|(root, members)| {
                            let rid = escape_html(&root.task_id);
                            let pname = store.project_display_name(root.project_id.as_deref(), root.agent_key.as_deref());
                            let (org_text, _, _, _) = tree_org_summary(store, members);
                            let (done_s, tot_s, pct) = tree_plan_progress(members);
                            let dag = render_shared_dag_html(
                                store,
                                &root.task_id,
                                members,
                                None,
                                "data-board-root",
                            );
                            format!(
                                r#"<section class="ha-dag-panel"><header class="ha-dag-panel-head"><div class="ha-dag-panel-title-wrap"><span class="ha-proj-chip">{}</span><span class="ha-dag-panel-title">{}</span><span class="ha-org-pill">{org_text}</span><span class="ha-progress-label tabular">{done_s}/{tot_s} · {pct}%</span></div><button type="button" class="ha-btn-sm" data-board-root="{rid}">打开该任务总控 ›</button></header>{dag}</section>"#,
                                escape_html(&pname),
                                escape_html(root.title.trim()),
                            )
                        })
                        .collect()
                },
            );
            let inactive_fold_key = "graph:inactive_tasks";
            let inactive_open = store.folds.is_open(inactive_fold_key);
            let offline_html = mux::mux2_lazy(
                inactive_open && total_offline > 0,
                (),
                |_| {
                    offline_groups
                        .iter()
                        .flat_map(|(_, m)| m.iter().copied())
                        .map(render_task_action_card)
                        .collect::<String>()
                },
                |_| String::new(),
            );
            format!(
                r#"<div class="ha-graph-stack">{online_html}</div>{}{offline_html}"#,
                render_fold_trigger(
                    inactive_fold_key,
                    &format!("非在线任务（{total_offline}）"),
                    inactive_open,
                ),
            )
        },
    ));
    out
}

fn render_design_panel(store: &UiV2AppStore) -> String {
    let mut out = render_sec_label("新建多模型协同设计群聊 (Design Room)", "POST /api/op/design/new");
    out.push_str(&format!(
        r#"<div class="group-box"><div class="mono-field-row"><input type="text" id="input-design-title" class="mono-input" placeholder="设计主题（可选，例如：高并发调度器重构）" autocomplete="off" />{}</div></div>"#,
        render_inline_input_submit_row(&InlineSubmitRowSpec {
            input_id: "input-design-goal",
            value: "",
            placeholder: "输入设计目标与核心约束（自动分配 ≥3 模型会审）",
            submit_label: "+ 创建并启动",
            submit_attr: "data-bop-form",
            submit_val: "design-create",
            chip_submit: false,
        })
    ));
    out.push_str(&render_sec_label(&format!("活跃与历史设计会话 ({})", store.design_sessions.len()), "Sessions"));
    out.push_str(&mux::mux2_lazy(
        store.design_sessions.is_empty(),
        (),
        |_| render_empty_group_notice("当前项目暂无多模型协同设计会话 · 在上方输入设计目标即可一键拉起会审"),
        |_| {
            let mut cards = String::new();
            for d in &store.design_sessions {
                let (msg_id, cont_form) = (format!("input-design-msg-{}", d.design_id), format!("design-continue:{}", d.design_id));
                let (op_fin, op_bug, op_stop) = (
                    format!("design:{}:finalize", d.design_id),
                    format!("design:{}:deliver_bug", d.design_id),
                    format!("design:{}:stop", d.design_id),
                );
                let inline_row = render_inline_input_submit_row(&InlineSubmitRowSpec {
                    input_id: &msg_id,
                    value: "",
                    placeholder: "输入人类指导并推进下一轮...",
                    submit_label: "推进 ›",
                    submit_attr: "data-bop-form",
                    submit_val: &cont_form,
                    chip_submit: true,
                });
                let mut btns = Vec::with_capacity(4);
                btns.extend(mux::mux_opt_lazy(
                    d.doc_path.as_ref(),
                    |p| vec![ChipBtn::attr("预览 design.md", "data-open-md", p, false)],
                    Vec::new,
                ));
                btns.push(ChipBtn::bop("定稿方案", &op_fin, None, false));
                btns.push(ChipBtn::bop("一键转 Feature 单", &op_bug, Some("feature"), false));
                btns.push(ChipBtn::bop("停止", &op_stop, None, false));
                let right_st = format!(r#"<span style="font-size:11px;color:var(--text-2);">{}</span>"#, escape_html(&d.status));
                cards.push_str(&render_entity_action_card(&EntityCardSpec {
                    title: &d.title,
                    right_html: &right_st,
                    subtitle: Some(&d.summary),
                    mono_subtitle: false,
                    extra_html: &inline_row,
                    btns: &btns,
                }));
            }
            cards
        },
    ));
    out
}

fn render_swarm_card(proj: &crate::store::WorkspaceProjectEntry, online_count: usize) -> String {
    let pid_esc = escape_html(&proj.id);
    let cur_high = mux::mux2(proj.high_concurrency, "true", "false");
    let next_high = mux::mux2(proj.high_concurrency, "false", "true");
    let cur_berserk = mux::mux2(proj.berserk_mode, "true", "false");
    let next_berserk = mux::mux2(proj.berserk_mode, "false", "true");
    let cur_max = proj.max_concurrency.max(1);
    let available = (cur_max as usize).saturating_sub(online_count);
    let over = online_count.saturating_sub(cur_max as usize);
    let over_note = mux::mux2_owned(
        over > 0,
        format!(" · 超配 {over} 路（不强杀已有任务）"),
        String::new(),
    );
    let mut preset_btns = String::new();
    for n in [1u32, 2, 4, 6, 8, 12] {
        let st = mux::mux2(
            cur_max == n,
            "background:var(--text);color:var(--bg);font-weight:650;",
            "",
        );
        let n_high = mux::mux2(n >= 3, "true", "false");
        preset_btns.push_str(&format!(
            r#"<button type="button" class="chip-btn" data-bop="project:{pid_esc}:update" data-bop-arg1="{n_high}" data-bop-arg2="{n}" data-bop-arg3="{cur_berserk}" style="{st}">{n}</button>"#
        ));
    }
    let high_style = mux::mux2(
        proj.high_concurrency,
        "background:var(--text);color:var(--bg);font-weight:650;",
        "",
    );
    let berserk_style = mux::mux2(
        proj.berserk_mode,
        "background:var(--text);color:var(--bg);font-weight:650;",
        "",
    );
    format!(
        r#"<div class="settings-sec-label"><span>项目总在线并发上限 (project.update)</span><span class="tabular">在线 {online_count} / 上限 {cur_max}</span></div><div class="group-box proj-conc-card"><div class="proj-conc-summary tabular">当前在线 {online_count} / 上限 {cur_max}（空余 {available} 路{over_note} · 含交互 Agent + Lead + Worker，下调不强杀已有任务）</div><div class="proj-conc-input-row"><span class="proj-conc-row-label">自定义上限</span><input id="input-proj-concurrency-{pid_esc}" class="proj-conc-num tabular" type="number" min="1" max="32" step="1" value="{cur_max}"><button type="button" class="subtle-btn" data-bop-form="proj-concurrency:{pid_esc}">保存</button><span class="proj-conc-presets">{preset_btns}</span></div><div class="proj-conc-toggles"><button type="button" class="chip-btn" data-bop="project:{pid_esc}:update" data-bop-arg1="{next_high}" data-bop-arg2="{cur_max}" data-bop-arg3="{cur_berserk}" style="{high_style}">{}</button><button type="button" class="chip-btn" data-bop="project:{pid_esc}:update" data-bop-arg1="{cur_high}" data-bop-arg2="{cur_max}" data-bop-arg3="{next_berserk}" style="{berserk_style}">{}</button><button type="button" class="chip-btn" data-bop="project:{pid_esc}:delete" title="从工作区移除此项目（不删除磁盘文件）">移除项目 ×</button></div></div>"#,
        mux::mux2(
            proj.high_concurrency,
            "Swarm 高并发：已开启 ✓",
            "Swarm 高并发：已关闭"
        ),
        mux::mux2(
            proj.berserk_mode,
            "狂暴模式 (Berserk)：已开启 ✓",
            "狂暴模式 (Berserk)：已关闭"
        )
    )
}

fn render_overview_panel(store: &UiV2AppStore, scoped_tasks: &[&TaskSnapshot]) -> String {
    let is_ceo_overview = store.scene == PrimaryScene::CeoOriginHome
        || store.active_agent_key.starts_with("global:");
    let mut out = String::new();
    out.push_str(&mux::mux2_lazy(
        is_ceo_overview,
        (),
        |_| render_ceo_overview_pulse_tiles(store),
        |_| String::new(),
    ));
    let scope_path_label = mux::mux2_lazy(
        is_ceo_overview,
        (),
        |_| "全局总控作用域".to_string(),
        |_| {
            store
                .active_project()
                .map(|p| p.cwd.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    (!store.agent_primary_path.is_empty())
                        .then_some(store.agent_primary_path.as_str())
                })
                .unwrap_or("全局总控作用域")
                .to_string()
        },
    );
    let mut rows = vec![
        PlanarGroupRow::static_kv(
            "当前活跃会话",
            store.session_display_label(&store.active_agent_key),
            DotSemantic::Normal,
        ),
        PlanarGroupRow::static_kv(
            mux::mux2(is_ceo_overview, "作用域", "工作区主路径"),
            scope_path_label,
            DotSemantic::Normal,
        ),
        PlanarGroupRow::static_kv(
            "模型路由",
            {
                let m = store.provider_model.active_model.trim();
                let p = store.provider_model.active_provider.trim();
                mux::mux2_owned(
                    m.is_empty(),
                    p.to_string(),
                    mux::mux2_owned(p.is_empty(), m.to_string(), format!("{m} · {p}")),
                )
            },
            DotSemantic::Normal,
        ),
    ];
    rows.extend(mux::mux2_owned(
        !store.agent_sandbox_mode.is_empty(),
        vec![PlanarGroupRow::static_kv(
            "沙箱模式",
            store.agent_sandbox_mode.clone(),
            DotSemantic::Normal,
        )],
        Vec::new(),
    ));
    let swarm_card = mux::mux2_lazy(
        is_ceo_overview,
        (),
        |_| String::new(),
        |_| {
            mux::mux_opt_lazy(
                store.active_project(),
                |proj| {
                    let next_pause = mux::mux2(proj.paused, "false", "true");
                    rows.push(PlanarGroupRow {
                        leading_icon: Some((
                            IconId::ToolGuard,
                            mux::mux2(proj.paused, DotSemantic::Abnormal, DotSemantic::Normal),
                        )),
                        title: format!("项目调度状态：{}", proj.name),
                        subtitle: Some("暂停后该项目不再自动拉起新的后台子任务".into()),
                        trailing_text: Some(
                            mux::mux2(
                                proj.paused,
                                "已暂停 · 恢复 ›",
                                "运行中 · 暂停 ›",
                            )
                            .into(),
                        ),
                        trailing_dot: DotSemantic::None,
                        action_attr: Some((
                            "data-bop-proj-pause".into(),
                            format!("{}:{next_pause}", proj.id),
                        )),
                        highlighted: false,
                    });
                    let online_count = crate::ops::build_global_workers_distribution(store)
                        .project_running_count(&proj.id);
                    render_swarm_card(proj, online_count)
                },
                String::new,
            )
        },
    );
    out.push_str(&render_planar_group_box(&rows));
    out.push_str(&swarm_card);
    out.push_str(&mux::mux2_lazy(
        is_ceo_overview,
        (),
        |_| String::new(),
        |_| {
            let active_overview_tasks: Vec<&TaskSnapshot> = scoped_tasks
                .iter()
                .copied()
                .filter(|t| is_task_currently_active(t))
                .collect();
            let history_overview_count =
                scoped_tasks.len().saturating_sub(active_overview_tasks.len());
            let mut tail = mux::mux2_lazy(
                active_overview_tasks.is_empty(),
                (),
                |_| String::new(),
                |_| {
                    format!(
                        "{}{}",
                        render_sec_label("当前进行中任务", "Active"),
                        render_live_task_tree_html_with_runtime(
                            &build_task_tree_nodes(&active_overview_tasks),
                            false,
                            &store.task_runtime_status,
                        )
                    )
                },
            );
            tail.push_str(&mux::mux2_lazy(
                history_overview_count > 0,
                (),
                |_| {
                    render_history_footer_link(&format!(
                        "已完成历史任务（{history_overview_count} 项）"
                    ))
                },
                |_| String::new(),
            ));
            tail
        },
    ));
    out
}

fn render_bug_auto_dispatch_box(store: &UiV2AppStore) -> String {
    mux::mux_opt_lazy(
        store.active_project(),
        |proj| {
            let pid = escape_html(&proj.id);
            let status_label = store
                .auto_dispatch_status
                .get(&proj.id)
                .map(|st| st.label.clone())
                .unwrap_or_else(|| {
                    format!(
                        "处理中 --/{} · 等待刷新",
                        proj.auto_dispatch_idle_threshold
                    )
                });
            let checked = mux::mux2(proj.auto_dispatch_bugs_enabled, " checked", "");
            let cooldown_min = ((proj.auto_dispatch_cooldown_secs + 59) / 60).max(1);
            format!(
                r#"<div class="settings-sec-label"><span>Bug 空闲自动补齐派发</span><span>Auto Dispatch</span></div><div class="group-box"><div style="display:flex;gap:10px;align-items:center;flex-wrap:wrap;"><label style="display:inline-flex;gap:6px;align-items:center;font-size:12px;"><input type="checkbox" id="input-auto-dispatch-enabled-{pid}"{checked} /> 启用自动派发</label><label style="display:inline-flex;gap:6px;align-items:center;font-size:12px;">处理中任务 &lt; <input type="number" id="input-auto-dispatch-threshold-{pid}" class="mono-input" style="margin-top:0;width:72px;" min="1" max="50" value="{}" /> 时补齐</label><label style="display:inline-flex;gap:6px;align-items:center;font-size:12px;">冷却 <input type="number" id="input-auto-dispatch-cooldown-{pid}" class="mono-input" style="margin-top:0;width:72px;" min="1" max="60" value="{cooldown_min}" /> 分钟</label><button type="button" class="mini-pill-action" data-bop-form="project-auto-dispatch:{pid}">保存自动派发</button></div><div style="font-size:11.5px;color:var(--text-3);margin-top:8px;">{status_label} · 按 P0→P3 顺序自动补齐到项目交互 Agent</div></div>"#,
                proj.auto_dispatch_idle_threshold,
            )
        },
        String::new,
    )
}

fn render_bugs_panel(store: &UiV2AppStore) -> String {
    let mut out = render_bug_auto_dispatch_box(store);
    out.push_str(
        r#"<div class="settings-sec-label"><span>快速登记新缺陷 / 需求 (Bug & Feature Ledger)</span><span>Create</span></div><div class="group-box"><div class="mono-field-row"><div style="display:flex;gap:6px;"><select id="input-bug-sev" class="mono-input" style="margin-top:0;width:82px;"><option value="P0">P0</option><option value="P1" selected>P1</option><option value="P2">P2</option><option value="P3">P3</option></select><select id="input-bug-kind" class="mono-input" style="margin-top:0;width:98px;"><option value="bug" selected>Bug</option><option value="feature">Feature</option></select><input type="text" id="input-bug-title" class="mono-input" style="margin-top:0;flex:1;" placeholder="输入缺陷或需求标题..." autocomplete="off" /><button type="button" class="mini-pill-action" data-bop-form="bug-create" style="background:var(--text);color:var(--bg);font-weight:650;flex-shrink:0;">+ 登记</button></div></div></div>"#,
    );
    let rows: Vec<TriageItemRow> = store
        .bugs
        .iter()
        .map(|b| TriageItemRow {
            id: b.id.clone(),
            tag_prefix: format!("[{} · {}]", b.severity, b.id),
            title: b.title.clone(),
            subtitle: Some(b.source_note.clone()),
            right_badge: Some(mux::mux2(b.dispatched, "已派发", "待派发").to_string()),
            dot: mux::mux2(b.dispatched, DotSemantic::Normal, DotSemantic::Abnormal),
        })
        .collect();
    let cfg = BatchTriageConfig {
        domain_key: "bugs",
        empty_ok_message: "当前账本无待修缺陷",
        primary_submit_label: "批量派发给项目交互 Agent",
        secondary_reject_label: None,
        top_n_shortcut_label: Some("按 P0→P3 选中前 5 项待派发"),
        submit_before_list: true,
        force_submit_label: Some("强制再派发（忽略已有任务）"),
    };
    out.push_str(&render_batch_triage_list(&cfg, &store.bug_selection, &rows));

    let dispatched_bugs: Vec<_> = store.bugs.iter().filter(|b| b.dispatched).take(8).collect();
    out.push_str(&mux::mux2_lazy(
        dispatched_bugs.is_empty(),
        (),
        |_| String::new(),
        |_| {
            let reopen_rows: Vec<PlanarGroupRow> = dispatched_bugs
                .into_iter()
                .map(|b| {
                    PlanarGroupRow::interactive(
                        Some((IconId::PanelBugs, DotSemantic::Normal)),
                        format!("[{}] {}", b.severity, b.title),
                        Some(b.id.clone()),
                        "重开 ›",
                        "data-bop",
                        format!("bug:{}:reopen", b.id),
                    )
                })
                .collect();
            format!(
                "{}{}",
                render_sec_label("已派发 / 已关闭项（点击可重开）", "Reopen"),
                render_planar_group_box(&reopen_rows)
            )
        },
    ));
    out
}

fn render_tickets_panel(store: &UiV2AppStore, scoped_tasks: &[&TaskSnapshot]) -> String {
    let mut out = render_sec_label("新建结构化工单 (Ticket)", "Create");
    out.push_str(
        r#"<div class="group-box"><div class="mono-field-row"><div style="display:flex;gap:6px;"><select id="input-ticket-kind" class="mono-input" style="margin-top:0;width:108px;"><option value="feature" selected>Feature</option><option value="bug">Bug</option><option value="dev">Dev</option><option value="work">Work</option><option value="debug">Debug</option><option value="discussion">Discussion</option><option value="search">Search</option></select><input type="text" id="input-ticket-title" class="mono-input" style="margin-top:0;flex:1;" placeholder="输入工单目标与验收条件..." autocomplete="off" /><button type="button" class="mini-pill-action" data-bop-form="ticket-create" style="background:var(--text);color:var(--bg);font-weight:650;flex-shrink:0;">+ 新建工单</button></div></div></div>"#,
    );
    out.push_str(&mux::mux2_lazy(
        store.tickets.is_empty(),
        (),
        |_| String::new(),
        |_| {
            let mut tickets_out = render_sec_label("工单", "");
            for t in &store.tickets {
                let is_done = t.status == "resolved" || t.status == "closed";
                let dot = mux::mux2(is_done, DotSemantic::Normal, DotSemantic::Abnormal);
                let (op_res, op_aud) = (format!("ticket:{}:resolve", t.ticket_id), format!("ticket:{}:audit", t.ticket_id));
                let mut btns = Vec::with_capacity(4);
                btns.extend(mux::mux_opt_lazy(
                    t.task_id.as_ref(),
                    |tid| vec![ChipBtn::attr("任务详情 ›", "data-drill-task", tid, false)],
                    Vec::new,
                ));
                btns.extend(mux::mux_opt_lazy(
                    t.owner_agent_key.as_ref(),
                    |ak| vec![ChipBtn::attr("进入会话 ›", "data-select-session", ak, false)],
                    Vec::new,
                ));
                btns.extend(mux::mux2_owned(
                    !is_done,
                    vec![
                        ChipBtn::bop("完结工单", &op_res, None, true),
                        ChipBtn::bop("独立审计", &op_aud, None, false),
                    ],
                    Vec::new(),
                ));
                let title = format!("{} · {}", t.ticket_id, t.title);
                let right = render_dot_label(dot, &t.status, false);
                tickets_out.push_str(&render_entity_action_card(&EntityCardSpec {
                    title: &title,
                    right_html: &right,
                    subtitle: Some(&t.summary),
                    mono_subtitle: false,
                    extra_html: "",
                    btns: &btns,
                }));
            }
            tickets_out
        },
    ));

    let receipt_tasks: Vec<_> = scoped_tasks
        .iter()
        .copied()
        .filter(|t| !t.review_receipts.is_empty() || t.ticket_id.is_some())
        .collect();
    out.push_str(&mux::mux2_lazy(
        receipt_tasks.is_empty(),
        (),
        |_| {
            mux::mux2_lazy(
                store.tickets.is_empty(),
                (),
                |_| render_empty_group_notice("当前作用域暂无关联工单或 ReviewReceipt 凭证"),
                |_| String::new(),
            )
        },
        |_| {
            let mut cards = render_sec_label("关联验收凭证任务 (ReviewReceipts)", "Receipts");
            for snap in receipt_tasks {
                cards.push_str(&render_task_action_card(snap));
            }
            cards
        },
    ));
    out
}

fn render_members_panel(store: &UiV2AppStore) -> String {
    let mut out = mux::mux_opt_lazy(
        store.active_project(),
        |proj| {
            let pname = store.project_display_name(Some(&proj.id), None);
            let mut section = render_sec_label(
                &format!("项目角色会话（{pname} · 点击进入会话或停止推理）"),
                "Project",
            );
            for ag in &proj.agents {
                let is_cur = ag.key == store.active_agent_key;
                let role_label = store.role_display_for_agent(&ag.key);
                let stop_op = format!("runtime:{}:stop_agent", ag.key);
                let right_btns = format!(
                    r#"<div style="display:flex;gap:6px;">{}{}</div>"#,
                    render_chip_btn(&ChipBtn::bop("停止执行", &stop_op, None, false)),
                    render_chip_btn(&ChipBtn::attr(
                        mux::mux2(is_cur, "当前会话", "进入会话 ›"),
                        "data-select-session",
                        &ag.key,
                        is_cur
                    )),
                );
                section.push_str(&render_entity_action_card(&EntityCardSpec {
                    title: &role_label,
                    right_html: &right_btns,
                    subtitle: Some(&pname),
                    mono_subtitle: false,
                    extra_html: "",
                    btns: &[],
                }));
            }
            section
        },
        String::new,
    );
    out.push_str(&mux::mux2_lazy(
        store.global_agents.is_empty(),
        (),
        |_| String::new(),
        |_| {
            let global_rows: Vec<PlanarGroupRow> = store
                .global_agents
                .iter()
                .map(|ag| {
                    let is_cur = ag.key == store.active_agent_key;
                    let role_label = store.role_display_for_agent(&ag.key);
                    PlanarGroupRow {
                        leading_icon: Some((
                            IconId::CeoHome,
                            mux::mux2(is_cur, DotSemantic::Normal, DotSemantic::None),
                        )),
                        title: role_label,
                        subtitle: Some("全局总控".to_string()),
                        trailing_text: Some(
                            mux::mux2(is_cur, "当前会话", "进入会话 ›").to_string(),
                        ),
                        trailing_dot: DotSemantic::None,
                        action_attr: Some(("data-select-session".into(), ag.key.clone())),
                        highlighted: is_cur,
                    }
                })
                .collect();
            format!(
                "{}{}",
                render_sec_label("全局常驻角色会话（点击直接进入会话）", "Global"),
                render_planar_group_box(&global_rows)
            )
        },
    ));
    out
}

fn render_patrol_panel(store: &UiV2AppStore) -> String {
    mux::mux2_lazy(
        store.patrol_items.is_empty(),
        (),
        |_| {
            mux::mux2_lazy(
                store.live_sync_enabled,
                (),
                |_| render_empty_group_notice("守护进程巡检池运行正常 · 当前无异常告警事件"),
                |_| {
                    let rows = vec![
                        PlanarGroupRow::static_kv(
                            "周期自进化巡检 (7200s)",
                            "运行正常 · 无僵尸租约",
                            DotSemantic::Normal,
                        ),
                        PlanarGroupRow::static_kv(
                            "Playbook 自动止血守卫",
                            "连续失败 2 次自动挂起告警",
                            DotSemantic::Normal,
                        ),
                    ];
                    render_planar_group_box(&rows)
                },
            )
        },
        |_| {
            let mut out = render_sec_label("定时巡检任务与事件池（点击可立即触发巡检）", "Patrol");
            let mut job_rows: Vec<PlanarGroupRow> = Vec::new();
            let mut event_traces: Vec<ToolTraceItem> = Vec::new();
            for p in &store.patrol_items {
                mux::mux_opt_lazy(
                    p.job_id.as_ref(),
                    |jid| {
                        job_rows.push(PlanarGroupRow::interactive(
                            Some((IconId::PanelPatrol, p.dot)),
                            p.title.clone(),
                            Some(p.subtitle.clone()),
                            "立即触发 ›",
                            "data-bop",
                            format!("patrol:{jid}:trigger"),
                        ));
                    },
                    || {
                        event_traces.push(ToolTraceItem {
                            tool_name: p.title.clone(),
                            target_summary: p.subtitle.clone(),
                            dot: p.dot,
                            status_text: mux::mux2_owned(
                                p.dot == DotSemantic::Abnormal,
                                "告警".to_string(),
                                "正常".to_string(),
                            ),
                        });
                    },
                );
            }
            out.push_str(&mux::mux2_lazy(
                job_rows.is_empty(),
                (),
                |_| String::new(),
                |_| render_planar_group_box(&job_rows),
            ));
            out.push_str(&mux::mux2_lazy(
                event_traces.is_empty(),
                (),
                |_| String::new(),
                |_| {
                    format!(
                        "{}{}",
                        render_sec_label("近期巡检轨迹折叠详情", "Trace"),
                        render_tool_trace_fold("patrol_trace", &store.folds, &event_traces)
                    )
                },
            ));
            out
        },
    )
}

fn render_browser_panel(store: &UiV2AppStore) -> String {
    let bs = &store.browser_state;
    let is_human = bs.control_mode == "human_control";
    let mode_text = mux::mux2(
        bs.session_id.is_empty(),
        "空闲 · 输入网址新建会话",
        mux::mux2(
            is_human,
            "人工接管中（点击下方画面直接转发点击）",
            "观察模式 · Agent 控制",
        ),
    );
    let takeover_lbl = mux::mux2(is_human, "完成并交还 Agent", "请求人工接管");
    let mut out = format!(
        r#"<div class="group-box" style="padding:14px;"><div style="display:flex;justify-content:space-between;align-items:center;gap:8px;margin-bottom:10px;"><span style="font-weight:600;color:var(--text);">浏览器 ({})</span>{}</div><div style="display:flex;gap:6px;margin-bottom:10px;"><input type="text" id="input-browser-url" class="mono-input" style="margin-top:0;flex:1;" value="{}" placeholder="输入网址打开或导航..." autocomplete="off" /><button type="button" class="mini-pill-action" data-bop-form="browser-open" style="background:var(--text);color:var(--bg);font-weight:650;flex-shrink:0;">打开 / 导航</button></div>"#,
        escape_html(&bs.device),
        render_dot_label(
            mux::mux2(is_human, DotSemantic::Abnormal, DotSemantic::Normal),
            mode_text,
            true
        ),
        escape_html(&bs.url)
    );
    out.push_str(&mux::mux_opt_lazy(
        bs.frame_data_url.as_ref(),
        |data_url| {
            format!(
                r#"<div style="border-radius:10px;overflow:hidden;border:1px solid var(--line-1);background:var(--bg);"><img id="ha-v2-browser-img" src="{}" alt="浏览器实时视口" data-br-w="{}" data-br-h="{}" data-br-human="{}" style="display:block;width:100%;cursor:{};" /></div>"#,
                escape_html(data_url),
                bs.width,
                bs.height,
                mux::mux2(is_human, "1", "0"),
                mux::mux2(is_human, "crosshair", "default")
            )
        },
        || {
            r#"<div style="padding:20px;border-radius:10px;background:var(--bg);border:1px solid color-mix(in srgb, var(--text) 8%, transparent);font-size:12.5px;color:var(--text-muted);text-align:center;">当前暂无活动浏览器视口画面 · 输入网址点击「打开 / 导航」或点击下方「刷新画面」同步现有 Agent 会话</div>"#.to_string()
        },
    ));
    out.push_str(&format!(
        r#"<div style="margin-top:10px;display:flex;flex-wrap:wrap;justify-content:flex-end;gap:8px;"><button type="button" class="chip-btn" data-bop="browser:local:frame">{}<span>刷新画面</span></button><button type="button" class="chip-btn" data-bop="browser:local:takeover" style="background:var(--text);color:var(--bg);font-weight:650;">{takeover_lbl}</button><button type="button" class="chip-btn" data-bop="browser:local:close">关闭会话</button></div></div>"#,
        render_icon_svg(IconId::PanelBrowser, 13, DotSemantic::None)
    ));
    out
}

fn render_inbox_panel(store: &UiV2AppStore) -> String {
    let proj_exp = mux::mux_opt_lazy(
        store.active_project(),
        |p| p.explicit_agent_key.clone(),
        || store.active_agent_key.clone(),
    );
    let mut addr_rows = vec![PlanarGroupRow::interactive(
        Some((IconId::CeoHome, DotSemantic::Normal)),
        "全局会话",
        Some(store.ceo_agent_key.clone()),
        "进入会话 ›",
        "data-select-session",
        store.ceo_agent_key.clone(),
    )];
    addr_rows.extend(mux::mux2_owned(
        proj_exp != store.ceo_agent_key && !proj_exp.is_empty(),
        vec![PlanarGroupRow::interactive(
            Some((IconId::ActFolder, DotSemantic::Normal)),
            "当前项目交互主会话键",
            Some(proj_exp.clone()),
            "进入会话 ›",
            "data-select-session",
            proj_exp.clone(),
        )],
        Vec::new(),
    ));
    let mut out = render_sec_label("发送消息", "");
    out.push_str(&render_planar_group_box(&addr_rows));
    out.push_str(&format!(
        r#"<div class="group-box"><div class="mono-field-row"><div style="font-size:11.5px;color:var(--text-2);">从 `{}` 发送到其他会话</div><div style="display:flex;gap:6px;margin-top:6px;"><input type="text" id="input-comm-to" class="mono-input" style="margin-top:0;width:150px;" value="{}" placeholder="目标会话" autocomplete="off" /><input type="text" id="input-comm-body" class="mono-input" style="margin-top:0;flex:1;" placeholder="输入协同消息内容..." autocomplete="off" /><button type="button" class="mini-pill-action" data-bop-form="agent-comm" style="background:var(--text);color:var(--bg);font-weight:650;flex-shrink:0;">投递 ›</button></div></div></div>"#,
        escape_html(&store.active_agent_key),
        escape_html(&proj_exp)
    ));

    out.push_str(&mux::mux2_lazy(
        store.provider_model.turbo_enabled,
        (),
        |_| String::new(),
        |_| {
            let mut section = String::new();
            section.push_str(
                r#"<div class="settings-sec-label"><span>当前会话免审批安全目录白名单</span><span>Allowed Paths</span></div><div class="group-box">"#,
            );
            section.push_str(&mux::mux2_lazy(
                store.allowed_paths.is_empty(),
                (),
                |_| {
                    let fallback_p = store
                        .active_project()
                        .map(|p| p.cwd.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("默认受工作区目录沙箱保护");
                    format!(
                        r#"<div class="group-item is-static"><span style="font-family:var(--font-mono);font-size:12px;color:var(--text);">{}</span></div>"#,
                        escape_html(fallback_p)
                    )
                },
                |_| {
                    let mut paths = String::new();
                    for p in &store.allowed_paths {
                        let p_esc = escape_html(p);
                        paths.push_str(&format!(
                            r#"<div class="group-item is-static"><span style="font-family:var(--font-mono);font-size:12px;color:var(--text);word-break:break-all;">{p_esc}</span><button type="button" class="text-link-mini" data-bop="agent:local:remove_path" data-bop-arg1="{p_esc}">移除 ×</button></div>"#
                        ));
                    }
                    paths
                },
            ));
            section.push_str(&format!(
                r#"<div class="mono-field-row"><div style="font-size:11.5px;color:var(--text-2);">新增免审批目录绝对路径</div>{}</div></div>"#,
                render_inline_input_submit_row(&InlineSubmitRowSpec {
                    input_id: "input-allowed-path",
                    value: "",
                    placeholder: "/Volumes/extension/code/...",
                    submit_label: "授权目录",
                    submit_attr: "data-ui-act",
                    submit_val: "add-allowed-path",
                    chip_submit: false,
                })
            ));
            section
        },
    ));

    out
}

fn normalize_dir_key(raw: &str) -> &str {
    raw.trim().trim_end_matches('/')
}

fn is_dir_registered(store: &UiV2AppStore, candidate: &str) -> bool {
    let key = normalize_dir_key(candidate);
    !key.is_empty()
        && store
            .workspaces
            .iter()
            .any(|ws| normalize_dir_key(&ws.cwd) == key)
}

fn build_ws_breadcrumbs_html(current_path: &str) -> String {
    let clean = current_path.trim();
    mux::mux2_lazy(
        clean.is_empty(),
        (),
        |_| r#"<span class="ws-crumb-muted">尚未加载目录</span>"#.to_string(),
        |_| {
            let root_btn = r#"<button type="button" class="ws-crumb-btn" data-browse-dir="/">/</button>"#;
            let segments: Vec<&str> = clean
                .split('/')
                .filter(|seg| !seg.is_empty())
                .collect();
            let (_, trail) = segments.iter().fold(
                (String::new(), vec![root_btn.to_string()]),
                |(mut acc, mut parts), seg| {
                    acc.push('/');
                    acc.push_str(seg);
                    let esc_path = escape_html(&acc);
                    let esc_seg = escape_html(seg);
                    parts.push(format!(
                        r#"<span class="ws-crumb-sep" aria-hidden="true">/</span><button type="button" class="ws-crumb-btn" data-browse-dir="{esc_path}">{esc_seg}</button>"#
                    ));
                    (acc, parts)
                },
            );
            trail.join("")
        },
    )
}

fn render_workspaces_panel(store: &UiV2AppStore) -> String {
    let browser = &store.ws_dir_browser;
    let cur = browser.current_path.trim();
    let cur_esc = escape_html(cur);
    let base_name = mux::mux2(
        browser.basename.trim().is_empty(),
        cur.rsplit('/').find(|s| !s.is_empty()).unwrap_or(""),
        browser.basename.trim(),
    );
    let base_esc = escape_html(base_name);
    let filter_raw = browser.filter_query.trim();
    let filter_lower = filter_raw.to_ascii_lowercase();
    let filter_esc = escape_html(&browser.filter_query);

    let parent_btn = mux::mux_opt_lazy(
        browser.parent_path.as_deref(),
        |parent| {
            let esc_parent = escape_html(parent);
            format!(r#"<button type="button" class="ws-root-btn" data-browse-dir="{esc_parent}">↑ 上一级</button>"#)
        },
        || r#"<button type="button" class="ws-root-btn" disabled>↑ 上一级</button>"#.to_string(),
    );
    let cur_action_html = mux::mux2_lazy(
        cur.is_empty(),
        (),
        |_| String::new(),
        |_| {
            mux::mux2_lazy(
                is_dir_registered(store, cur),
                (),
                |_| r#"<span class="ws-dir-added-pill">当前目录已添加</span>"#.to_string(),
                |_| {
                    format!(
                        r#"<button type="button" class="ws-dir-add-primary" data-quick-add-ws="{cur_esc}" data-ws-name="{base_esc}">+ 添加当前目录</button>"#
                    )
                },
            )
        },
    );
    let crumbs_html = build_ws_breadcrumbs_html(cur);

    let matched_dirs: Vec<_> = browser
        .dirs
        .iter()
        .filter(|d| {
            filter_lower.is_empty() || d.name.to_ascii_lowercase().contains(&filter_lower)
        })
        .collect();
    let folder_ic = render_icon_svg(IconId::ActFolder, 15, DotSemantic::None);
    let list_inner_html = mux::priority_mux_lazy(
        (store, browser, &matched_dirs, folder_ic.as_str()),
        [
            (browser.loading && browser.dirs.is_empty(), |_| {
                render_empty_group_notice("正在读取目录...")
            }),
            (browser.error.is_some(), |(_, b, _, _)| {
                let msg = b.error.as_deref().unwrap_or("读取目录失败");
                format!(
                    r#"<div class="ws-dir-error">{}</div>"#,
                    escape_html(msg)
                )
            }),
            (matched_dirs.is_empty(), |_| {
                render_empty_group_notice(
                    "当前目录没有匹配的子文件夹，可直接点击上方「+ 添加当前目录」",
                )
            }),
        ],
        |(st, _, dirs, ic)| {
            dirs.iter()
                .map(|d| {
                    let path_esc = escape_html(&d.path);
                    let name_esc = escape_html(&d.name);
                    let action_html = mux::mux2_lazy(
                        is_dir_registered(st, &d.path),
                        (),
                        |_| r#"<span class="ws-dir-added-pill">已添加</span>"#.to_string(),
                        |_| {
                            format!(
                                r#"<button type="button" class="ws-dir-add-btn" data-quick-add-ws="{path_esc}" data-ws-name="{name_esc}">+ 添加</button>"#
                            )
                        },
                    );
                    format!(
                        r#"<div class="ws-dir-row"><button type="button" class="ws-dir-open-btn" data-browse-dir="{path_esc}">{ic}<span class="ws-dir-name">{name_esc}</span><span class="ws-dir-chevron" aria-hidden="true">›</span></button>{action_html}</div>"#
                    )
                })
                .collect::<Vec<_>>()
                .join("")
        },
    );

    let name_placeholder = mux::mux2_owned(
        base_name.is_empty(),
        "工作区名称（可选，默认目录名）".to_string(),
        format!("默认：{base_name}"),
    );
    let name_placeholder_esc = escape_html(&name_placeholder);

    let is_local_android = crate::ops::is_android_local_host_mode(&store.bootstrap)
        && (store.conn.profile == crate::ops::ConnProfileKind::Localhost
            || store
                .hosts
                .iter()
                .find(|h| h.host_id == store.conn.connected_host_id)
                .is_some_and(|h| h.is_self));
    let root_shortcut_btn = mux::mux2(
        is_local_android,
        r#"<button type="button" class="ws-root-btn" data-browse-dir="">工作区</button><button type="button" class="ws-root-btn" data-browse-dir="/storage/emulated/0">内部存储</button>"#,
        r#"<button type="button" class="ws-root-btn" data-browse-dir="">~ 主目录</button><button type="button" class="ws-root-btn" data-browse-dir="/Volumes">/Volumes</button>"#,
    );
    let cwd_placeholder = mux::mux2(
        is_local_android,
        "/storage/emulated/0/Documents/my-project",
        "/Volumes/extension/code/my-service",
    );
    let mut out = String::from(
        r#"<div class="ws-panel-top-bar"><button type="button" class="v2-settings-back-btn" data-center-tab="session" data-goto-panel="session">← 返回会话</button></div>"#,
    );
    out.push_str(&render_sec_label("选择目录添加工作区", "工作区"));
    out.push_str(&format!(
        r#"<div class="group-box ws-picker-shell"><div class="ws-picker-bar"><div class="ws-picker-roots">{parent_btn}{root_shortcut_btn}</div>{cur_action_html}</div><div class="ws-breadcrumbs" aria-label="当前路径">{crumbs_html}</div><input type="search" id="input-ws-dir-filter" class="mono-input ws-dir-filter" data-ws-dir-filter="1" value="{filter_esc}" placeholder="筛选当前目录下的文件夹..." autocomplete="off" /><div class="ws-dir-list">{list_inner_html}</div><div class="ws-picker-footer"><div class="ws-picker-foot-row"><input type="text" id="input-ws-cwd" class="mono-input" data-sync-value="1" value="{cur_esc}" placeholder="{cwd_placeholder}" autocomplete="off" /><button type="button" class="subtle-btn ws-jump-btn" data-ui-act="browse-workspace-cwd">跳转</button></div><div class="ws-picker-foot-row"><input type="text" id="input-ws-name" class="mono-input" placeholder="{name_placeholder_esc}" autocomplete="off" /><button type="button" class="mini-pill-action ws-submit-btn" data-ui-act="create-workspace">+ 添加工作区</button></div></div></div>"#
    ));
    out
}

fn render_memory_panel(store: &UiV2AppStore) -> String {
    let rows: Vec<TriageItemRow> = store
        .memory_candidates
        .iter()
        .map(|m| TriageItemRow {
            id: m.id.clone(),
            tag_prefix: m.scope_tag.clone(),
            title: m.title.clone(),
            subtitle: Some(m.reviewer_verdict.clone()),
            right_badge: Some("待审".into()),
            dot: m.dot,
        })
        .collect();
    let cfg = BatchTriageConfig {
        domain_key: "memory",
        empty_ok_message: "所有候选长期记忆均已审批归档",
        primary_submit_label: "批准晋升选中记忆",
        secondary_reject_label: Some("驳回"),
        top_n_shortcut_label: None,
        submit_before_list: false,
        force_submit_label: None,
    };
    let mut out = render_batch_triage_list(&cfg, &store.memory_selection, &rows);

    let rec_rows = vec![PlanarGroupRow::interactive(
        Some((IconId::PanelMemory, DotSemantic::Normal)),
        "触发长期记忆全量对账与冲突归并",
        Some("自动扫描重复条目并合并过期约束".into()),
        "立即对账 ›",
        "data-bop",
        "memory:global:reconcile_run",
    )];
    out.push_str(&render_planar_group_box(&rec_rows));
    out.push_str(&mux::mux2_lazy(
        store.stored_memories.is_empty(),
        (),
        |_| String::new(),
        |_| {
            let stored_rows: Vec<PlanarGroupRow> = store
                .stored_memories
                .iter()
                .map(|(_id, sc, title)| {
                    PlanarGroupRow::static_kv(
                        title.clone(),
                        format!("[{sc}]"),
                        DotSemantic::Normal,
                    )
                })
                .collect();
            format!(
                "{}{}",
                render_sec_label(&format!("已生效长期记忆库 ({})", store.stored_memories.len()), "Stored"),
                render_planar_group_box(&stored_rows)
            )
        },
    ));
    out
}

fn resolve_stats_source_label(store: &UiV2AppStore) -> String {
    let active_host_name = store
        .hosts
        .iter()
        .find(|h| h.host_id == store.conn.connected_host_id)
        .map(|h| h.display_name.trim())
        .filter(|s| !s.is_empty());
    let base_name = mux::mux_opt_lazy(
        active_host_name,
        |n| n.to_string(),
        || {
            mux::mux2_lazy(
                !store.conn.account_handle.trim().is_empty(),
                (),
                |_| store.conn.account_handle.trim().to_string(),
                |_| "当前节点".to_string(),
            )
        },
    );
    let kind_lbl = mux::mux2(
        store.conn.profile == crate::ops::ConnProfileKind::Localhost,
        "本地",
        "远端",
    );
    format!("{base_name} · {kind_lbl}")
}

fn format_trend_axis_label(raw: &str) -> String {
    let trimmed = raw.trim();
    mux::mux_opt_lazy(
        trimmed.rsplit_once(' ').map(|(_, t)| t),
        |t| t.chars().take(5).collect(),
        || {
            mux::mux2_lazy(
                trimmed.len() >= 10
                    && trimmed.as_bytes().get(4) == Some(&b'-')
                    && trimmed.as_bytes().get(7) == Some(&b'-'),
                trimmed,
                |s| s.chars().skip(5).take(5).collect(),
                |s| s.chars().take(5).collect(),
            )
        },
    )
}

fn render_stats_panel(store: &UiV2AppStore) -> String {
    let source_esc = escape_html(&resolve_stats_source_label(store));
    let can_scope_project =
        !store.active_project_id.is_empty() && store.scene != PrimaryScene::CeoOriginHome;
    let active_range = store.stats_range.as_str();
    let active_scope = mux::mux2(
        can_scope_project && store.stats_scope == "project",
        "project",
        "all",
    );
    let active_tab = store.stats_breakdown_tab.as_str();
    let refresh_lbl = mux::mux2(store.stats_loading, "刷新中…", "刷新");

    let mut out = String::with_capacity(4096);
    out.push_str(&format!(
        r#"<div class="stats-page"><div class="stats-head"><div class="stats-head-left"><button type="button" class="stats-back-btn" data-goto-panel="session">← 返回</button><h2 class="stats-title">用量统计</h2></div><div class="stats-head-right"><span class="stats-source-pill"><span class="dot live" aria-hidden="true"></span>{source_esc}</span><button type="button" class="stats-refresh-btn" data-stats-refresh="1">{refresh_lbl}</button></div></div>"#
    ));

    let range_pills: String = [
        ("today", "今日"),
        ("last_week", "7天"),
        ("cycle", "30天"),
        ("history", "全部"),
    ]
    .iter()
    .map(|(k, lbl)| {
        let act_cls = mux::mux2(*k == active_range, " is-active", "");
        let pressed = mux::mux2(*k == active_range, "true", "false");
        format!(
            r#"<button type="button" class="stats-pill{act_cls}" data-stats-range="{k}" aria-pressed="{pressed}">{lbl}</button>"#
        )
    })
    .collect();

    let scope_pills = mux::mux2_lazy(
        can_scope_project,
        (),
        |_| {
            let all_cls = mux::mux2(active_scope == "all", " is-active", "");
            let proj_cls = mux::mux2(active_scope == "project", " is-active", "");
            let all_p = mux::mux2(active_scope == "all", "true", "false");
            let proj_p = mux::mux2(active_scope == "project", "true", "false");
            format!(
                r#"<div class="stats-pill-group" role="group" aria-label="统计范围"><button type="button" class="stats-pill{all_cls}" data-stats-scope="all" aria-pressed="{all_p}">全部项目</button><button type="button" class="stats-pill{proj_cls}" data-stats-scope="project" aria-pressed="{proj_p}">当前项目</button></div>"#
            )
        },
        |_| {
            r#"<div class="stats-pill-group" role="group" aria-label="统计范围"><button type="button" class="stats-pill is-active" data-stats-scope="all" aria-pressed="true">全部项目</button></div>"#.to_string()
        },
    );
    out.push_str(&format!(
        r#"<div class="stats-filter-bar"><div class="stats-pill-group" role="group" aria-label="时间窗">{range_pills}</div>{scope_pills}</div>"#
    ));

    let body_html = mux::mux_opt_lazy(
        store.usage_kpis.as_ref(),
        |kpi| {
            let err_dot = mux::mux2(
                kpi.errors_short.starts_with("0 "),
                "dot live",
                "dot err",
            );
            let mut s = format!(
                r#"<div class="stats-kpi-grid"><div class="stats-kpi-card"><div class="stats-kpi-label">总 Token</div><div class="stats-kpi-value tabular">{}</div><div class="stats-kpi-sub tabular">{}</div></div><div class="stats-kpi-card"><div class="stats-kpi-label">调用次数</div><div class="stats-kpi-value tabular">{}</div><div class="stats-kpi-sub tabular">{}</div></div><div class="stats-kpi-card"><div class="stats-kpi-label">缓存命中</div><div class="stats-kpi-value tabular">{}</div><div class="stats-kpi-sub tabular">{}</div></div><div class="stats-kpi-card"><div class="stats-kpi-label"><span class="{err_dot}" aria-hidden="true"></span> 错误调用</div><div class="stats-kpi-value tabular">{}</div><div class="stats-kpi-sub">{}</div></div></div>"#,
                escape_html(&kpi.total_tokens_short),
                escape_html(&kpi.in_out_sub),
                escape_html(&kpi.calls_short),
                escape_html(&kpi.avg_latency_sub),
                escape_html(&kpi.cache_hit_label),
                escape_html(&kpi.cache_hit_sub),
                escape_html(&kpi.errors_short),
                escape_html(mux::mux2(kpi.errors_short.starts_with("0 "), "运行平稳", "存在失败请求")),
            );

            let trend_html = mux::mux2_lazy(
                kpi.time_series.is_empty(),
                (),
                |_| r#"<div class="stats-trend-card"><div class="stats-section-head"><span>用量趋势</span><span class="muted">暂无数据</span></div></div>"#.to_string(),
                |_| {
                    let total_bars = kpi.time_series.len();
                    let bars: String = kpi
                        .time_series
                        .iter()
                        .enumerate()
                        .map(|(idx, b)| {
                            let h = b.height_pct.clamp(4, 100);
                            let tip = escape_html(&format!(
                                "{} · {} Token · {} 次",
                                b.label, b.tokens_label, b.calls
                            ));
                            let lbl_short = mux::mux2_lazy(
                                total_bars > 8 && idx % 2 == 1 && idx + 1 != total_bars,
                                (),
                                |_| String::new(),
                                |_| format_trend_axis_label(&b.label),
                            );
                            let err_cls = mux::mux2(b.errors > 0, " has-err", "");
                            format!(
                                r#"<div class="stats-bar-col" title="{tip}"><div class="stats-bar-track"><div class="stats-bar-fill{err_cls}" style="height:{h}%"></div></div><div class="stats-bar-lbl tabular">{}</div></div>"#,
                                escape_html(&lbl_short)
                            )
                        })
                        .collect();
                    let tz_badge = mux::mux2_lazy(
                        !kpi.timezone.is_empty(),
                        (),
                        |_| escape_html(&kpi.timezone),
                        |_| "Token".to_string(),
                    );
                    format!(
                        r#"<div class="stats-trend-card"><div class="stats-section-head"><span>用量趋势</span><span class="muted">{tz_badge}</span></div><div class="stats-bars">{bars}</div></div>"#
                    )
                },
            );
            s.push_str(&trend_html);

            let alert_cnt = kpi.cache_anomaly_rows.len();
            let anomaly_lbl = mux::mux2_lazy(
                alert_cnt > 0,
                alert_cnt,
                |n| format!("缓存异常 ({n})"),
                |_| "缓存异常".to_string(),
            );
            let tabs_html: String = [
                ("model", "按模型".to_string()),
                ("project", "按项目".to_string()),
                ("role", "按角色".to_string()),
                ("task", "按任务".to_string()),
                ("anomaly", anomaly_lbl),
            ]
            .iter()
            .map(|(k, lbl)| {
                let act_cls = mux::mux2(*k == active_tab, " is-active", "");
                let sel = mux::mux2(*k == active_tab, "true", "false");
                format!(
                    r#"<button type="button" class="stats-tab-btn{act_cls}" role="tab" aria-selected="{sel}" data-stats-tab="{k}">{}</button>"#,
                    escape_html(lbl)
                )
            })
            .collect();
            s.push_str(&format!(
                r#"<div class="stats-tab-strip" role="tablist" aria-label="统计维度">{tabs_html}</div>"#
            ));

            let tab_body = mux::priority_mux_lazy(
                kpi,
                [
                    (active_tab == "project", |k| {
                        mux::mux2_lazy(
                            k.by_project_rows.is_empty(),
                            (),
                            |_| r#"<div class="stats-empty-card">当前时间窗内无项目用量明细</div>"#.to_string(),
                            |_| {
                                render_hairline_table(
                                    Some("按项目用量明细"),
                                    &["项目".into(), "调用".into(), "总 Token".into(), "缓存".into()],
                                    &k.by_project_rows,
                                    None,
                                )
                            },
                        )
                    }),
                    (active_tab == "role", |k| {
                        mux::mux2_lazy(
                            k.by_role_rows.is_empty(),
                            (),
                            |_| r#"<div class="stats-empty-card">当前时间窗内无角色用量明细</div>"#.to_string(),
                            |_| {
                                render_hairline_table(
                                    Some("按角色用量明细"),
                                    &["角色".into(), "调用".into(), "总 Token".into(), "缓存".into()],
                                    &k.by_role_rows,
                                    None,
                                )
                            },
                        )
                    }),
                    (active_tab == "task", |k| {
                        mux::mux2_lazy(
                            k.by_task_rows.is_empty(),
                            (),
                            |_| r#"<div class="stats-empty-card">当前时间窗内无任务用量明细</div>"#.to_string(),
                            |_| {
                                render_hairline_table(
                                    Some("按任务用量明细"),
                                    &["任务".into(), "角色".into(), "总 Token".into(), "缓存".into()],
                                    &k.by_task_rows,
                                    None,
                                )
                            },
                        )
                    }),
                    (active_tab == "anomaly", |k| {
                        mux::mux2_lazy(
                            k.cache_anomaly_rows.is_empty(),
                            (),
                            |_| r#"<div class="stats-empty-card">当前时间窗内无缓存异常</div>"#.to_string(),
                            |_| {
                                render_hairline_table(
                                    Some("缓存命中异常告警"),
                                    &["目标".into(), "命中率".into(), "级别".into(), "摘要".into()],
                                    &k.cache_anomaly_rows,
                                    None,
                                )
                            },
                        )
                    }),
                ],
                |k| {
                    mux::mux2_lazy(
                        k.by_model_rows.is_empty(),
                        (),
                        |_| r#"<div class="stats-empty-card">当前时间窗内无模型用量明细</div>"#.to_string(),
                        |_| {
                            render_hairline_table(
                                Some("按模型用量与缓存命中明细"),
                                &["模型".into(), "调用".into(), "总 Token".into(), "缓存".into()],
                                &k.by_model_rows,
                                None,
                            )
                        },
                    )
                },
            );
            s.push_str(&format!(r#"<div class="stats-table-scroll">{tab_body}</div>"#));
            s
        },
        || {
            let msg = mux::mux2(store.stats_loading, "正在同步用量统计…", "暂无用量统计数据，点击右上角「刷新」重试");
            format!(r#"<div class="stats-empty-card">{msg}</div>"#)
        },
    );
    out.push_str(&body_html);

    let provider_rows = vec![PlanarGroupRow::interactive(
        Some((IconId::SysProvider, DotSemantic::Normal)),
        "立即执行全部 Provider 实时探活",
        Some("校验各模型通道可用性与熔断恢复".into()),
        "探活 ›",
        "data-bop",
        "provider:all:health_probe",
    )];
    out.push_str(&render_planar_group_box(&provider_rows));
    out.push_str("</div>");
    out
}

fn node_type_label(t: &str) -> &'static str {
    const ROWS: &[(&str, &str)] = &[
        ("storage", "存储节点"),
        ("router", "路由器"),
        ("vps", "VPS"),
        ("dev_host", "开发主机"),
        ("mobile", "移动端"),
        ("host", "主机"),
    ];
    ROWS.iter()
        .find(|(key, _)| *key == t)
        .map(|(_, label)| *label)
        .unwrap_or("主机")
}

fn agent_tier_label(t: &str) -> &'static str {
    const ROWS: &[(&str, &str)] = &[
        ("tier0_remote_exec_only", "T0 纯远控"),
        ("tier1_thin_agent", "T1 瘦代理"),
        ("tier2_full_agent", "T2 全量 Agent"),
        ("tier3_dev_cluster_member", "T3 开发集群"),
    ];
    ROWS.iter()
        .find(|(key, _)| *key == t)
        .map(|(_, label)| *label)
        .unwrap_or("T0 纯远控")
}

fn render_nodes_storage_subview(store: &UiV2AppStore) -> String {
    let mut out = String::new();
    out.push_str(&mux::mux_opt_lazy(
        store.storage_pool.fail_closed_node_id.as_deref(),
        |fc_id| {
            let scope = store.storage_pool.fail_closed_scope.as_deref().unwrap_or("global");
            format!(
                r#"<div class="group-box" style="padding:12px 14px;margin-bottom:10px;border-color:var(--status-danger);"><div style="font-size:12.5px;color:var(--status-danger);font-weight:600;">Fail-Closed 存储告警</div><div style="font-size:12px;color:var(--text-2);margin-top:4px;">已配置的 {scope} 默认存储节点 <code>{}</code> 当前离线或不可用。系统不会静默切换到其他存储节点，请恢复节点或显式变更默认路由。</div></div>"#,
                escape_html(fc_id)
            )
        },
        String::new,
    ));
    let resolved_summary = mux::mux_opt_lazy(
        store.storage_pool.resolved_default_node_id.as_deref(),
        |nid| {
            let name = store.storage_pool.resolved_default_name.as_deref().unwrap_or(nid);
            let scope = store.storage_pool.resolved_scope.as_deref().unwrap_or("auto_selected");
            format!(
                r#"当前解析默认存储：<code>{}</code>（{} · 来源：{scope}）"#,
                escape_html(name),
                escape_html(nid)
            )
        },
        || "当前无可用在线默认存储节点".to_string(),
    );
    let clear_btn = mux::mux2(
        store.storage_pool.global_default_node_id.is_some() && store.can_mutate_global_registry,
        r#"<button type="button" class="chip-btn" data-nodes-action="clear_global_storage">清除全局默认（允许自动选主）</button>"#,
        "",
    );
    out.push_str(&format!(
        r#"<div class="group-box" style="padding:12px 14px;margin-bottom:10px;display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;"><div style="font-size:12px;color:var(--text);">{resolved_summary}</div>{clear_btn}</div>"#
    ));

    let storage_nodes: Vec<&NodeRegistryRow> = store
        .node_registry
        .iter()
        .filter(|n| !n.archived && (n.has_storage || n.node_type == "storage"))
        .collect();
    out.push_str(&mux::mux2_lazy(
        storage_nodes.is_empty(),
        &storage_nodes,
        |_| r#"<div class="group-box" style="padding:14px;font-size:12px;color:var(--text-3);">尚未发现存储节点。可在“节点总览”中登记 NAS / 存储节点或编辑现有节点附加存储协议声明。</div>"#.to_string(),
        |nodes| {
            let mut rendered = String::new();
            for sn in nodes.iter().copied() {
                let star = mux::mux2(sn.is_global_default_storage, " ★ 全局默认", "");
                let protos = mux::mux2_owned(
                    sn.storage_protocols.is_empty(),
                    "未声明协议".to_string(),
                    sn.storage_protocols.join(" / "),
                );
                let mount = mux::mux2_owned(
                    sn.storage_mount_hint.is_empty(),
                    "未配置挂载提示".to_string(),
                    sn.storage_mount_hint.clone(),
                );
                let status_txt = mux::mux2(sn.online, "在线", "离线");
                let action_btn = mux::mux2_owned(
                    store.can_mutate_global_registry && !sn.is_global_default_storage,
                    format!(
                        r#"<button type="button" class="chip-btn" data-nodes-action="set_global_storage" data-node-id="{}">设为全局默认</button>"#,
                        escape_html(&sn.node_id)
                    ),
                    String::new(),
                );
                rendered.push_str(&format!(
                    r#"<div class="group-box" style="padding:12px 14px;margin-bottom:8px;display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;"><div><div style="font-size:13px;color:var(--text);font-weight:600;">{}{star} <span style="font-size:11px;font-weight:400;color:var(--text-3);">({status_txt} · 优先级 {})</span></div><div style="font-size:11.5px;color:var(--text-2);margin-top:3px;">协议：{} · 挂载提示：<code>{}</code></div></div><div style="display:flex;gap:6px;">{action_btn}</div></div>"#,
                    escape_html(&sn.display_name),
                    sn.storage_priority,
                    escape_html(&protos),
                    escape_html(&mount),
                ));
            }
            rendered
        },
    ));

    let rows: Vec<Vec<String>> = store
        .storage_pool
        .project_overrides
        .iter()
        .map(|(pid, nid)| vec![pid.clone(), nid.clone()])
        .collect();
    out.push_str(&mux::mux2_lazy(
        rows.is_empty(),
        &rows,
        |_| String::new(),
        |rows| {
            render_hairline_table(
                Some("项目级默认存储覆盖"),
                &["项目 ID".into(), "绑定存储节点".into()],
                rows,
                None,
            )
        },
    ));

    let can_bind_override = store.can_mutate_global_registry
        && !storage_nodes.is_empty()
        && !store.projects.is_empty();
    out.push_str(&mux::mux2_owned(can_bind_override, {
        let proj_opts: String = store
            .projects
            .iter()
            .map(|p| {
                format!(
                    r#"<option value="{}">{}</option>"#,
                    escape_html(&p.id),
                    escape_html(&p.name)
                )
            })
            .collect();
        let node_opts: String = storage_nodes
            .iter()
            .map(|n| {
                format!(
                    r#"<option value="{}">{}</option>"#,
                    escape_html(&n.node_id),
                    escape_html(&n.display_name)
                )
            })
            .collect();
        format!(
            r#"<div class="group-box" style="padding:12px 14px;margin-top:10px;"><div style="font-size:12px;color:var(--text);margin-bottom:8px;">新增/更新项目覆盖</div><div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center;"><select id="ha-storage-proj-sel" class="chip-btn">{proj_opts}</select><select id="ha-storage-node-sel" class="chip-btn">{node_opts}</select><button type="button" class="chip-btn" data-nodes-action="set_project_storage">绑定项目默认存储</button></div></div>"#
        )
    }, String::new()));
    out
}

fn render_nodes_dev_groups_subview(store: &UiV2AppStore) -> String {
    let mut out = String::new();
    let dev_hosts: Vec<&NodeRegistryRow> = store
        .node_registry
        .iter()
        .filter(|n| !n.archived && (n.node_type == "dev_host" || n.services.iter().any(|s| s == "dev_workspace")))
        .collect();
    out.push_str(r#"<div class="group-box" style="padding:14px;margin-bottom:10px;"><div style="font-size:13px;color:var(--text);font-weight:600;">开发组拓扑（Phase 3 规划预览）</div><div style="font-size:12px;color:var(--text-2);margin-top:4px;">DevGroup 将以虚拟能力编组叠加在下方开发主机之上，支持跨组目录感知与基于 Ticket + SwarmBoard + ReviewReceipt 的显式协作验收。</div></div>"#);
    let rows: Vec<Vec<String>> = dev_hosts
        .iter()
        .map(|n| {
            vec![
                n.display_name.clone(),
                n.role_label.clone(),
                n.platform.clone(),
                agent_tier_label(&n.agent_tier).to_string(),
                mux::mux2_owned(n.online, "在线".into(), "离线".into()),
            ]
        })
        .collect();
    out.push_str(&render_hairline_table(
        Some("已发现的开发主机候选节点"),
        &["节点".into(), "角色".into(), "平台".into(), "执行层级".into(), "状态".into()],
        &rows,
        Some(4),
    ));
    out
}

fn render_nodes_overview_subview(store: &UiV2AppStore) -> String {
    let mut out = String::new();
    let f_type = store.nodes_filter_type.as_str();
    let f_tier = store.nodes_filter_tier.as_str();
    let chip = |attr: &str, val: &str, cur: &str, label: &str| {
        let active = cur == val || (val == "all" && cur.is_empty());
        let st = mux::mux2(active, "border-color:var(--text);color:var(--text);font-weight:600;", "");
        format!(r#"<button type="button" class="chip-btn" style="{st}" {attr}="{val}">{label}</button>"#)
    };
    let add_btn = mux::mux2(
        store.can_mutate_global_registry,
        r#"<button type="button" class="chip-btn" style="margin-left:auto;" data-nodes-action="toggle_manual_form">+ 登记 Tier 0 节点</button>"#,
        "",
    );
    out.push_str(&format!(
        r#"<div style="display:flex;gap:6px;flex-wrap:wrap;align-items:center;margin-bottom:8px;">{}{}{}{}{}{}{}{add_btn}</div>"#,
        chip("data-nodes-filter-type", "all", f_type, "全部类型"),
        chip("data-nodes-filter-type", "storage", f_type, "存储"),
        chip("data-nodes-filter-type", "router", f_type, "路由器"),
        chip("data-nodes-filter-type", "vps", f_type, "VPS"),
        chip("data-nodes-filter-type", "host", f_type, "主机"),
        chip("data-nodes-filter-type", "dev_host", f_type, "开发主机"),
        chip("data-nodes-filter-type", "mobile", f_type, "移动端"),
    ));
    out.push_str(&format!(
        r#"<div style="display:flex;gap:6px;flex-wrap:wrap;align-items:center;margin-bottom:10px;">{}{}{}{}{}</div>"#,
        chip("data-nodes-filter-tier", "all", f_tier, "全部层级"),
        chip("data-nodes-filter-tier", "tier0_remote_exec_only", f_tier, "T0 纯远控"),
        chip("data-nodes-filter-tier", "tier1_thin_agent", f_tier, "T1 瘦代理"),
        chip("data-nodes-filter-tier", "tier2_full_agent", f_tier, "T2 全量"),
        chip("data-nodes-filter-tier", "tier3_dev_cluster_member", f_tier, "T3 开发集群"),
    ));

    out.push_str(&mux::mux2(
        store.manual_node_form_open && store.can_mutate_global_registry,
        r#"<div class="group-box" style="padding:12px 14px;margin-bottom:10px;"><div style="font-size:12.5px;color:var(--text);font-weight:600;margin-bottom:8px;">登记 Tier 0 哑节点（路由器 / NAS / 无 Agent VPS）</div><div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(140px,1fr));gap:8px;"><input id="ha-mn-id" class="chip-btn" style="text-align:left;" placeholder="节点 ID（如 t2s-nas）" /><input id="ha-mn-name" class="chip-btn" style="text-align:left;" placeholder="显示名称" /><select id="ha-mn-type" class="chip-btn"><option value="storage">存储节点</option><option value="router">路由器</option><option value="vps">VPS</option><option value="host">主机</option><option value="dev_host">开发主机</option><option value="mobile">移动端</option></select><select id="ha-mn-platform" class="chip-btn"><option value="nas">NAS</option><option value="openwrt">OpenWrt</option><option value="linux">Linux</option><option value="windows">Windows</option><option value="macos">macOS</option><option value="android">Android</option><option value="ios">iOS</option></select><input id="ha-mn-host" class="chip-btn" style="text-align:left;" placeholder="探测地址（如 100.77.11.8）" /><input id="ha-mn-port" class="chip-btn" style="text-align:left;" placeholder="探测端口（如 445）" /><input id="ha-mn-mount" class="chip-btn" style="text-align:left;" placeholder="存储挂载提示（可选）" /><input id="ha-mn-note" class="chip-btn" style="text-align:left;" placeholder="备注（可选）" /></div><div style="display:flex;gap:8px;margin-top:8px;"><button type="button" class="chip-btn" data-nodes-action="submit_manual_node">提交登记</button><button type="button" class="chip-btn" data-nodes-action="toggle_manual_form">取消</button></div></div>"#,
        "",
    ));

    let nodes_html = mux::mux2_lazy(
        store.node_registry.is_empty(),
        (),
        |_| {
            let rows_data: Vec<Vec<String>> = mux::mux2_lazy(
                !store.node_metrics.is_empty(),
                (),
                |_| {
                    store
                        .node_metrics
                        .iter()
                        .map(|n| {
                            vec![
                                n.display_name.clone(),
                                n.role_label.clone(),
                                n.cpu_mem_label.clone(),
                                n.status_label.clone(),
                            ]
                        })
                        .collect()
                },
                |_| {
                    vec![vec![
                        store.conn.account_handle.clone(),
                        "Node Master".into(),
                        "同步算力指标中...".into(),
                        "在线".into(),
                    ]]
                },
            );
            render_hairline_table(
                Some("跨机节点算力与实时状态"),
                &[
                    "主机节点".into(),
                    "角色".into(),
                    "CPU / 内存".into(),
                    "状态".into(),
                ],
                &rows_data,
                Some(3),
            )
        },
        |_| {
            let filtered: Vec<&NodeRegistryRow> = store
                .node_registry
                .iter()
                .filter(|n| !n.archived)
                .filter(|n| f_type == "all" || f_type.is_empty() || n.node_type == f_type)
                .filter(|n| f_tier == "all" || f_tier.is_empty() || n.agent_tier == f_tier)
                .collect();
            let mut list_html = String::new();
            for n in &filtered {
                let selected = store.selected_node_id.as_deref() == Some(n.node_id.as_str());
                let border_style = mux::mux2(selected, "border-color:var(--text);", "");
                let star = mux::mux2(n.is_global_default_storage, " ★", "");
                let lat = n
                    .probe_latency_ms
                    .map(|ms| format!(" · {ms}ms"))
                    .unwrap_or_default();
                let svcs = mux::mux2_owned(n.services.is_empty(), String::new(), n.services.join(" · "));
                let status_txt = mux::mux2(n.online, "在线", "离线");
                list_html.push_str(&format!(
                    r#"<div class="group-box" style="padding:10px 12px;margin-bottom:6px;cursor:pointer;{border_style}" data-select-node="{}"><div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;"><div style="font-size:13px;color:var(--text);font-weight:600;">{}{star} <span style="font-size:11px;font-weight:400;color:var(--text-2);margin-left:6px;">{}</span></div><div style="font-size:11.5px;color:var(--text-2);">{} · {} · {}{lat}</div></div><div style="font-size:11px;color:var(--text-3);margin-top:4px;">{} · {} · {svcs}</div></div>"#,
                    escape_html(&n.node_id),
                    escape_html(&n.display_name),
                    escape_html(&n.role_label),
                    node_type_label(&n.node_type),
                    escape_html(&n.platform),
                    status_txt,
                    agent_tier_label(&n.agent_tier),
                    escape_html(&n.cpu_mem_label),
                ));
            }
            let list_html = mux::mux2_owned(
                list_html.is_empty(),
                r#"<div class="group-box" style="padding:14px;font-size:12px;color:var(--text-3);">当前筛选条件下无匹配节点。</div>"#.to_string(),
                list_html,
            );
            let inspector_html = mux::mux_opt_lazy(
                store
                    .selected_node_id
                    .as_deref()
                    .and_then(|sid| store.node_registry.iter().find(|r| r.node_id == sid)),
                |sel| {
                    let mut actions = String::new();
                    actions.push_str(&mux::mux2_owned(
                        sel.role != "active_ceo" && sel.has_human_agent && sel.online,
                        format!(
                            r#"<button type="button" class="chip-btn" data-nodes-action="designate_ceo" data-node-id="{}">设为 Active CEO</button>"#,
                            escape_html(&sel.node_id)
                        ),
                        String::new(),
                    ));
                    actions.push_str(&mux::mux2_owned(
                        store.can_mutate_global_registry
                            && (sel.has_storage || sel.node_type == "storage")
                            && !sel.is_global_default_storage,
                        format!(
                            r#"<button type="button" class="chip-btn" data-nodes-action="set_global_storage" data-node-id="{}">设为全局默认存储</button>"#,
                            escape_html(&sel.node_id)
                        ),
                        String::new(),
                    ));
                    actions.push_str(&mux::mux2_owned(
                        sel.is_manual,
                        format!(
                            r#"<button type="button" class="chip-btn" data-nodes-action="probe_node" data-node-id="{}">立即探活</button>"#,
                            escape_html(&sel.node_id)
                        ),
                        String::new(),
                    ));
                    actions.push_str(&mux::mux2_owned(
                        store.can_mutate_global_registry && !sel.is_self,
                        format!(
                            r#"<button type="button" class="chip-btn" data-nodes-action="archive_node" data-node-id="{}">归档节点</button>"#,
                            escape_html(&sel.node_id)
                        ),
                        String::new(),
                    ));
                    let type_opts: String = [
                        ("storage", "存储节点"),
                        ("router", "路由器"),
                        ("vps", "VPS"),
                        ("host", "主机"),
                        ("dev_host", "开发主机"),
                        ("mobile", "移动端"),
                    ]
                    .iter()
                    .map(|(v, lbl)| {
                        let s = mux::mux2(sel.node_type == *v, " selected", "");
                        format!(r#"<option value="{v}"{s}>{lbl}</option>"#)
                    })
                    .collect();
                    let override_editor = mux::mux2_owned(
                        store.can_mutate_global_registry,
                        format!(
                            r#"<div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center;margin-top:8px;"><select id="ha-ov-type" class="chip-btn">{type_opts}</select><input id="ha-ov-name" class="chip-btn" style="text-align:left;" value="{}" placeholder="覆盖显示名" /><input id="ha-ov-note" class="chip-btn" style="text-align:left;" value="{}" placeholder="备注" /><button type="button" class="chip-btn" data-nodes-action="submit_node_override" data-node-id="{}">保存分类/备注</button></div>"#,
                            escape_html(&sel.display_name),
                            escape_html(&sel.note),
                            escape_html(&sel.node_id),
                        ),
                        String::new(),
                    );
                    let override_state = mux::mux2(
                        sel.has_override,
                        "已应用 AdminOverride",
                        "仅 Detected 自报/探测",
                    );
                    format!(
                        r#"<div class="group-box" style="padding:12px 14px;margin-top:10px;"><div style="font-size:12.5px;color:var(--text);font-weight:600;">节点检视 · {} <code style="font-weight:400;margin-left:6px;">{}</code></div><div style="font-size:11.5px;color:var(--text-2);margin-top:4px;">角色：{} · 类型：{} · 平台：{} · 层级：{} · 覆盖状态：{override_state}</div><div style="font-size:11.5px;color:var(--text-3);margin-top:4px;">服务清单：{} · 端点：<code>{}</code></div><div style="display:flex;gap:8px;flex-wrap:wrap;margin-top:8px;">{actions}</div>{override_editor}</div>"#,
                        escape_html(&sel.display_name),
                        escape_html(&sel.node_id),
                        escape_html(&sel.role_label),
                        node_type_label(&sel.node_type),
                        escape_html(&sel.platform),
                        agent_tier_label(&sel.agent_tier),
                        escape_html(&sel.services.join(", ")),
                        escape_html(&sel.endpoint_url),
                    )
                },
                String::new,
            );
            format!("{list_html}{inspector_html}")
        },
    );
    out.push_str(&nodes_html);
    out
}

fn render_nodes_panel(store: &UiV2AppStore) -> String {
    let mut out = render_sec_label("网络节点控制中心 · Active CEO / Node Master / 存储池", "Nodes");

    // Area 1: Account Control Banner & Subview Switcher
    let ceo_badge = mux::mux_opt_lazy(
        store.active_ceo_node_id.as_deref(),
        |ceo_id| format!(
            r#"<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;"><span style="font-size:12px;color:var(--text-2);">当前 Active CEO</span><code style="font-size:12px;padding:2px 8px;border:1px solid var(--line-1);border-radius:6px;color:var(--text);">{}</code><span style="font-size:11px;color:var(--text-3);">其余节点均为 Node Master（离线自治）</span></div>"#,
            escape_html(ceo_id)
        ),
        || r#"<div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;"><span style="font-size:12px;color:var(--status-warning);">尚未指定 Active CEO · 当前所有节点作为 Node Master 独立工作</span><button type="button" class="chip-btn" data-nodes-action="designate_ceo" data-node-id="">指定本机为 Active CEO</button></div>"#.to_string(),
    );
    let readonly_note = mux::mux2(
        !store.can_mutate_global_registry,
        r#"<div style="margin-top:6px;font-size:11.5px;color:var(--text-3);">只读缓存模式：Active CEO 已在其他节点生效，本 Node Master 仅允许本地运行，不可修改全局节点覆盖或默认存储。</div>"#,
        "",
    );
    let notice_html = store
        .node_action_notice
        .as_deref()
        .map(|m| {
            format!(
                r#"<div style="margin-top:6px;font-size:11.5px;color:var(--text-2);border-left:2px solid var(--line-1);padding-left:8px;">{}</div>"#,
                escape_html(m)
            )
        })
        .unwrap_or_default();
    out.push_str(&format!(
        r#"<div class="group-box" style="padding:12px 14px;margin-bottom:10px;">{ceo_badge}{readonly_note}{notice_html}</div>"#
    ));

    let cur_sub = store.nodes_subview.as_str();
    let sub_btn = |key: &str, label: &str| {
        let active = cur_sub == key || (key == "overview" && cur_sub.is_empty());
        let active_style = mux::mux2(active, "border-color:var(--text);color:var(--text);font-weight:600;", "");
        format!(
            r#"<button type="button" class="chip-btn" style="{active_style}" data-nodes-subview="{key}">{label}</button>"#
        )
    };
    out.push_str(&format!(
        r#"<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;margin-bottom:12px;">{}{}{}<button type="button" class="chip-btn" style="margin-left:auto;" data-nodes-action="refresh">刷新</button></div>"#,
        sub_btn("overview", "节点总览"),
        sub_btn("storage", "存储池与默认路由"),
        sub_btn("dev_groups", "开发组拓扑"),
    ));
    out.push_str(&mux::mux2_lazy(
        cur_sub == "storage",
        (),
        |_| render_nodes_storage_subview(store),
        |_| {
            mux::mux2_lazy(
                cur_sub == "dev_groups",
                (),
                |_| render_nodes_dev_groups_subview(store),
                |_| render_nodes_overview_subview(store),
            )
        },
    ));

    let pwr_rows = vec![PlanarGroupRow {
        leading_icon: Some((IconId::PanelStats, DotSemantic::Normal)),
        title: "低功耗静默节流模式（保留心跳 · 暂停后台巡检）".into(),
        subtitle: Some("适合笔记本电池供电或夜间待机".into()),
        trailing_text: Some(
            mux::mux2(
                store.remote_flags.low_power_mode,
                "已开启 · 关闭",
                "未开启 · 开启",
            )
            .into(),
        ),
        trailing_dot: mux::mux2(
            store.remote_flags.low_power_mode,
            DotSemantic::Normal,
            DotSemantic::None,
        ),
        action_attr: Some(("data-remote-flag".into(), "low_power".into())),
        highlighted: false,
    }];
    out.push_str(&render_planar_group_box(&pwr_rows));
    out
}

fn render_media_preview(store: &UiV2AppStore) -> String {
    let target = mux::mux2(
        store.preview_target.is_empty(),
        "preview.png",
        store.preview_target.as_str(),
    );
    let raw_url = build_raw_media_url(&store.conn.active_url, target);
    format!(
        r#"<div class="group-box" style="padding:14px;"><div style="font-size:12.5px;color:var(--text);margin-bottom:8px;">原图直览 ({})</div><img src="{}" alt="预览图像" style="width:100%;border-radius:10px;background:var(--bg);" /></div>"#,
        escape_html(target),
        escape_html(&raw_url)
    )
}

fn render_html_preview(store: &UiV2AppStore) -> String {
    let target = mux::mux2(
        store.preview_target.is_empty(),
        "index.html",
        store.preview_target.as_str(),
    );
    let raw_url = build_raw_media_url(&store.conn.active_url, target);
    format!(
        r#"<div class="group-box" style="padding:14px;"><div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;"><strong style="color:var(--text);">HTML 隔离沙箱预览</strong><button type="button" class="chip-btn" data-open-ext-url="{}">新标签页打开 ↗</button></div><div style="font-size:12px;color:var(--text-muted);margin-bottom:10px;">资源：<code>{}</code></div><iframe sandbox="allow-scripts" src="{}" title="HTML 预览" style="width:100%;height:420px;border:1px solid var(--line-1);border-radius:10px;background:var(--text);"></iframe></div>"#,
        escape_html(&raw_url),
        escape_html(target),
        escape_html(&raw_url)
    )
}

fn render_markdown_preview(store: &UiV2AppStore) -> String {
    let title = mux::mux2(
        store.markdown_preview_title.is_empty(),
        store.preview_target.as_str(),
        store.markdown_preview_title.as_str(),
    );
    format!(
        r#"<div class="group-box" style="padding:14px;"><div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;"><strong style="color:var(--text);">{}</strong><button type="button" class="chip-btn" data-open-raw-file="{}">下载原文件 ↓</button></div><div class="md-prose" style="color:var(--text);font-size:13.5px;line-height:1.68;">{}</div></div>"#,
        escape_html(title),
        escape_html(&store.preview_target),
        render_safe_markdown_html(&store.markdown_preview_content)
    )
}

fn render_changes_diff_drawer(store: &UiV2AppStore) -> String {
    let mut out = render_sec_label("变更文件集概览", "Workspace Diff");
    let mut any = false;
    for detail in store.task_details.values() {
        for f in &detail.changed_files {
            any = true;
            out.push_str(&render_unified_diff_card(f, &detail.status_label, &format!("+modified in task {}", detail.task_id)));
        }
    }
    out.push_str(&mux::mux2_lazy(
        any,
        (),
        |_| String::new(),
        |_| render_empty_group_notice("当前任务或会话暂无已记录的文件变更"),
    ));
    out
}

type PanelInput<'a> = (&'a UiV2AppStore, &'a [&'a TaskSnapshot]);

fn render_board_panel_input(input: PanelInput<'_>) -> String {
    render_board_panel(input.0, input.1)
}
fn render_history_panel_input(input: PanelInput<'_>) -> String {
    render_history_panel(input.0, input.1)
}
fn render_graph_panel_input(input: PanelInput<'_>) -> String {
    render_graph_panel(input.0, input.1)
}
fn render_design_panel_input(input: PanelInput<'_>) -> String {
    render_design_panel(input.0)
}
fn render_overview_panel_input(input: PanelInput<'_>) -> String {
    render_overview_panel(input.0, input.1)
}
fn render_bugs_panel_input(input: PanelInput<'_>) -> String {
    render_bugs_panel(input.0)
}
fn render_tickets_panel_input(input: PanelInput<'_>) -> String {
    render_tickets_panel(input.0, input.1)
}
fn render_members_panel_input(input: PanelInput<'_>) -> String {
    render_members_panel(input.0)
}
fn render_patrol_panel_input(input: PanelInput<'_>) -> String {
    render_patrol_panel(input.0)
}
fn render_browser_panel_input(input: PanelInput<'_>) -> String {
    render_browser_panel(input.0)
}
fn render_inbox_panel_input(input: PanelInput<'_>) -> String {
    render_inbox_panel(input.0)
}
fn render_memory_panel_input(input: PanelInput<'_>) -> String {
    render_memory_panel(input.0)
}
fn render_stats_panel_input(input: PanelInput<'_>) -> String {
    render_stats_panel(input.0)
}
fn render_nodes_panel_input(input: PanelInput<'_>) -> String {
    render_nodes_panel(input.0)
}
fn render_workspaces_panel_input(input: PanelInput<'_>) -> String {
    render_workspaces_panel(input.0)
}
fn render_unknown_panel_input(_input: PanelInput<'_>) -> String {
    String::new()
}

fn render_tabbed_panel(store: &UiV2AppStore, raw_tab: &str) -> String {
    let active_tab = mux::mux2(
        ALL_PANEL_TABS.iter().any(|t| t.key == raw_tab),
        raw_tab,
        "board",
    );
    let mut out = String::with_capacity(6800);
    out.push_str(r#"<div class="panel-tab-body" style="margin-top:12px;">"#);

    let scoped_tasks = scoped_tasks_for_panel(store);
    let body = mux::priority_mux_lazy(
        (store, scoped_tasks.as_slice()),
        [
            (active_tab == "board", render_board_panel_input),
            (active_tab == "history", render_history_panel_input),
            (active_tab == "graph", render_graph_panel_input),
            (active_tab == "design", render_design_panel_input),
            (active_tab == "overview", render_overview_panel_input),
            (active_tab == "bugs", render_bugs_panel_input),
            (active_tab == "tickets", render_tickets_panel_input),
            (active_tab == "members", render_members_panel_input),
            (active_tab == "patrol", render_patrol_panel_input),
            (active_tab == "browser", render_browser_panel_input),
            (active_tab == "inbox", render_inbox_panel_input),
            (active_tab == "memory", render_memory_panel_input),
            (active_tab == "stats", render_stats_panel_input),
            (active_tab == "nodes", render_nodes_panel_input),
            (active_tab == "workspaces", render_workspaces_panel_input),
        ],
        render_unknown_panel_input,
    );
    out.push_str(&body);
    out.push_str("</div>");
    out
}

#[derive(Clone, Copy)]
pub struct ProjectGlobalPanelsReq<'a>(pub &'a UiV2AppStore);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for ProjectGlobalPanelsReq<'a> {
    type Output = PanelsDrawerInput<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        project_panels_kind(req.0)
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for PanelsDrawerInput<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<String, String> {
        emit_panels_html(req)
    }
}

pub const CHIP_CHAIN_UI_V2_PROJECT_GLOBAL_PANELS_CIRCUIT: ChipChainSpec<2> = ChipChainSpec::new(
    "UiV2ProjectGlobalPanelsCircuit",
    "ui_v2_store_ref",
    "project_panels_html",
    [
        ChipStepSpec::new("ui_l0_view_guard", "ui_v2_store_ref", "project_panels_vm", Effect::Pure),
        ChipStepSpec::new("ui_l0_dom_projection", "project_panels_vm", "project_panels_html", Effect::Pure),
    ],
);

pub fn ui_v2_project_global_panels_circuit<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, ProjectGlobalPanelsReq<'a>, String> {
    Chain2::new(
        &CHIP_CHAIN_UI_V2_PROJECT_GLOBAL_PANELS_CIRCUIT,
        ui_l0_view_guard,
        ui_l0_dom_projection,
    )
}

pub fn render_project_global_panels_chip(store: &UiV2AppStore) -> Result<String, String> {
    ui_v2_project_global_panels_circuit()
        .run(&UI_V2_CHIP_POLICY_TABLE, ProjectGlobalPanelsReq(store))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::UiV2Action;

    #[test]
    fn renders_bento_hub_and_all_project_and_global_panels_without_blue() {
        let mut store = UiV2AppStore::new(392);
        store.drawer.drawer_kind = DrawerKind::BentoHub;
        let bento = render_project_global_panels_chip(&store).unwrap();
        assert!(bento.contains("全局工具"));
        assert!(!bento.contains("Board 五泳道看板"));
        assert!(bento.contains("调用链"));

        for tab in [
            "board", "history", "graph", "design", "overview", "bugs", "tickets", "members",
            "patrol", "browser", "inbox", "memory", "stats", "nodes", "workspaces",
        ] {
            store
                .apply_action(UiV2Action::OpenPanel {
                    panel_tab: tab.into(),
                })
                .unwrap();
            let html = render_project_global_panels_chip(&store).unwrap();
            assert!(!html.is_empty(), "empty panel for {tab}");
            assert!(!html.contains("3b82f6"), "forbidden blue in panel {tab}");
        }
    }

    #[test]
    fn stats_panel_and_dual_entries_render_complete_usage_view_without_blue() {
        let mut store = UiV2AppStore::new(392);
        store.active_project_id = "proj-1".into();
        store.scene = PrimaryScene::ProjectExplicitSession;
        store.conn.account_handle = "mac-studio".into();
        store.conn.profile = crate::ops::ConnProfileKind::Tailscale;
        store.usage_kpis = Some(crate::store::UsageStatsSummary {
            range_key: "today".into(),
            timezone: "Asia/Shanghai".into(),
            total_tokens_label: "125.4K (入 90.0K / 出 35.4K)".into(),
            total_tokens_short: "125.4K".into(),
            in_out_sub: "入 90.0K / 出 35.4K".into(),
            calls_label: "18 次 · 均延 420ms".into(),
            calls_short: "18 次".into(),
            avg_latency_sub: "均延 420ms".into(),
            cache_hit_label: "74%".into(),
            cache_hit_sub: "命中 66.6K".into(),
            errors_label: "0 次".into(),
            errors_short: "0 次".into(),
            time_series: vec![crate::store::UsageTimeBucket {
                label: "10:00".into(),
                total_tokens: 125400,
                tokens_label: "125.4K".into(),
                calls: 18,
                errors: 0,
                height_pct: 100,
            }],
            by_model_rows: vec![vec!["gpt-5".into(), "18 次".into(), "125.4K".into(), "缓存 74%".into()]],
            by_project_rows: vec![vec!["HumanAgent".into(), "18 次".into(), "125.4K".into(), "缓存 74%".into()]],
            by_role_rows: vec![vec!["Worker".into(), "14 次".into(), "100.0K".into(), "缓存 76%".into()]],
            by_task_rows: vec![vec!["实现统计页".into(), "Worker".into(), "62.0K".into(), "缓存 78%".into()]],
            cache_anomaly_status: "warning".into(),
            cache_anomaly_rows: vec![vec!["gpt-5".into(), "40% (基线 78%)".into(), "告警".into(), "命中下降".into()]],
        });
        store
            .apply_action(UiV2Action::OpenPanel {
                panel_tab: "stats".into(),
            })
            .unwrap();

        let panel = render_project_global_panels_chip(&store).unwrap();
        for expected in [
            "← 返回",
            "Mac Studio M3 Ultra · 远端",
            "data-stats-refresh=\"1\"",
            "data-stats-range=\"today\"",
            "data-stats-range=\"last_week\"",
            "data-stats-range=\"cycle\"",
            "data-stats-range=\"history\"",
            "data-stats-scope=\"all\"",
            "data-stats-scope=\"project\"",
            "stats-kpi-grid",
            "125.4K",
            "stats-bars",
            "按模型",
            "按项目",
            "按角色",
            "按任务",
            "缓存异常 (1)",
            "provider:all:health_probe",
        ] {
            assert!(panel.contains(expected), "missing `{expected}` in stats panel: {panel}");
        }
        assert!(!panel.contains("3b82f6"));

        store.folds.toggle("scope_menu");
        let shell = crate::chips::render_app_shell_chip(&store).unwrap();
        assert!(shell.contains(r#"data-goto-panel="stats""#));
        assert!(shell.contains("用量统计"));
        let sidebar = crate::chips::render_space_index_chip(&store).unwrap();
        assert!(sidebar.contains(r#"data-goto-panel="stats""#));
        assert!(sidebar.contains(">用量<"));

        assert_eq!(format_trend_axis_label("2026-12-25"), "12-25");
        assert_eq!(format_trend_axis_label("2026-12-25 14:00"), "14:00");
        assert_eq!(format_trend_axis_label("10:00"), "10:00");
    }

    #[test]
    fn archiving_task_hides_from_board_history_graph_approvals_and_stream() {
        let mut store = UiV2AppStore::new(1280);
        store.live_sync_enabled = false;
        store.sse_store = crate::ops::sse_delta_sync_op::SseDeltaStore::default();
        store.approval_items.clear();
        store.projects = vec![crate::store::WorkspaceProjectEntry {
            id: "proj-b".into(),
            name: "BoardProj".into(),
            raw_name: "BoardProj".into(),
            workspace_id: "ws".into(),
            workspace_group: "ws".into(),
            host_id: "local".into(),
            cwd: "/tmp/proj-b".into(),
            pinned: false,
            paused: false,
            high_concurrency: true,
            max_concurrency: 4,
            berserk_mode: false,
            auto_dispatch_bugs_enabled: false,
            auto_dispatch_idle_threshold: 0,
            auto_dispatch_cooldown_secs: 0,
            running_count: 0,
            alert_count: 0,
            explicit_agent_key: "proj-b:explicit".into(),
            is_self_source: false,
            agents: vec![],
        }];
        store.active_project_id = "proj-b".into();
        store.active_agent_key = "proj-b:explicit".into();
        store.scene = PrimaryScene::ProjectExplicitSession;

        let t: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-arch-ui",
            "title": "应该彻底隐藏的归档任务",
            "directive": "d",
            "projectId": "proj-b",
            "agentKey": "proj-b:explicit",
            "currentOwner": "proj-b:explicit",
            "sessionId": "main",
            "ownerEpoch": 1,
            "status": "waiting",
            "waitingQuestion": "待确认",
            "createdAt": "2026-12-28T10:00:00Z",
            "updatedAt": "2026-12-28T10:01:00Z"
        }))
        .unwrap();
        store.sse_store.upsert_task_snapshot(None, t);
        store.approval_items.push(crate::store::ApprovalInboxItem {
            id: "task-arch-ui".into(),
            ticket_id: "TKT-9".into(),
            project_id: "proj-b".into(),
            project_name: "BoardProj".into(),
            issued_by: "proj-b:explicit".into(),
            origin_initiator: "proj-b:explicit".into(),
            is_ceo_initiated: false,
            kind_tag: "[待审批]".into(),
            title: "应该彻底隐藏的归档任务".into(),
            reason: "待确认".into(),
            options: vec![],
            reviewer_hint: String::new(),
        });

        store
            .apply_action(UiV2Action::TaskOp {
                task_id: "task-arch-ui".into(),
                op: "archive".into(),
            })
            .unwrap();

        assert!(store.sse_store.get_task("task-arch-ui").unwrap().archived);
        assert!(store.approvals_for_project("proj-b").is_empty());

        for tab in ["board", "history", "graph"] {
            store
                .apply_action(UiV2Action::OpenPanel {
                    panel_tab: tab.into(),
                })
                .unwrap();
            let panel = render_project_global_panels_chip(&store).unwrap();
            assert!(
                !panel.contains("应该彻底隐藏的归档任务"),
                "archived task must not appear in {tab} panel: {panel}"
            );
            if tab == "board" {
                assert!(
                    !panel.contains(">已归档<"),
                    "board panel must not render 已归档 lane: {panel}"
                );
            }
        }
        let stream = crate::chips::render_borderless_stream_chip(&store).unwrap();
        assert!(
            !stream.contains("应该彻底隐藏的归档任务"),
            "archived task must not appear in stream/workers/completed: {stream}"
        );
    }

    #[test]
    fn scoped_board_renders_roster_filters_chronological_mentions_and_post_bar() {
        let mut store = UiV2AppStore::new(1280);
        store.live_sync_enabled = false;
        store.sse_store = crate::ops::sse_delta_sync_op::SseDeltaStore::default();
        store.projects = vec![crate::store::WorkspaceProjectEntry {
            id: "proj-sb".into(),
            name: "ScopedProj".into(),
            raw_name: "ScopedProj".into(),
            workspace_id: "ws".into(),
            workspace_group: "ws".into(),
            host_id: "local".into(),
            cwd: "/tmp/proj-sb".into(),
            pinned: false,
            paused: false,
            high_concurrency: true,
            max_concurrency: 4,
            berserk_mode: false,
            auto_dispatch_bugs_enabled: false,
            auto_dispatch_idle_threshold: 0,
            auto_dispatch_cooldown_secs: 0,
            running_count: 1,
            alert_count: 0,
            explicit_agent_key: "proj-sb:explicit".into(),
            is_self_source: false,
            agents: vec![],
        }];
        store.active_project_id = "proj-sb".into();
        store.active_agent_key = "proj-sb:explicit".into();
        store.scene = PrimaryScene::ProjectExplicitSession;

        let root: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-sb-root",
            "title": "统一 Board 主任务",
            "directive": "d",
            "projectId": "proj-sb",
            "agentKey": "proj-sb:explicit",
            "currentOwner": "proj-sb:explicit",
            "sessionId": "main",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-31T10:00:00Z",
            "updatedAt": "2026-12-31T10:01:00Z"
        }))
        .unwrap();
        let child: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-sb-w1",
            "parentTaskId": "task-sb-root",
            "title": "实现平面 Board UI",
            "directive": "d",
            "projectId": "proj-sb",
            "agentKey": "proj-sb:implicit",
            "currentOwner": "proj-sb:implicit",
            "subagentRole": "worker",
            "sessionId": "main",
            "ownerEpoch": 1,
            "status": "waiting",
            "createdAt": "2026-12-31T10:02:00Z",
            "updatedAt": "2026-12-31T10:03:00Z"
        }))
        .unwrap();
        store.sse_store.upsert_task_snapshot(None, root);
        store.sse_store.upsert_task_snapshot(None, child);

        // Empty state explanation
        let empty_html = render_embedded_board_panel(&store);
        assert!(empty_html.contains("data-scoped-board=\"1\""));
        assert!(empty_html.contains("暂无协作消息。"));
        assert!(empty_html.contains("data-board-stream-filter=\"all\""));
        assert!(empty_html.contains("data-board-stream-filter=\"assign_done\""));
        assert!(empty_html.contains("data-board-stream-filter=\"mentions_me\""));
        assert!(empty_html.contains("data-swarm-board-post=\"1\""));
        assert!(empty_html.contains("← @统一 Board 主任务"));

        // Populate chronological messages with mentions, kinds, and ticket ID
        store.swarm_board_notes = vec![
            crate::store::SwarmBoardNoteEntry {
                seq: 1,
                ts: "2026-12-31T10:04:00Z".into(),
                from_task_id: Some("task-sb-root".into()),
                from_name: "Lead".into(),
                from_role: "explicit".into(),
                kind: "assign".into(),
                text: "@worker 请完成 TKT-42 的平面视图".into(),
            },
            crate::store::SwarmBoardNoteEntry {
                seq: 2,
                ts: "2026-12-31T10:05:00Z".into(),
                from_task_id: Some("task-sb-w1".into()),
                from_name: "Worker".into(),
                from_role: "worker".into(),
                kind: "done".into(),
                text: "@explicit TKT-42 已交付".into(),
            },
            crate::store::SwarmBoardNoteEntry {
                seq: 3,
                ts: "2026-12-31T10:06:00Z".into(),
                from_task_id: Some("task-sb-w1".into()),
                from_name: "Worker".into(),
                from_role: "worker".into(),
                kind: "progress".into(),
                text: "常规进展：已完成布局".into(),
            },
            crate::store::SwarmBoardNoteEntry {
                seq: 4,
                ts: "2026-12-31T10:07:00Z".into(),
                from_task_id: Some("task-sb-w1".into()),
                from_name: "Worker".into(),
                from_role: "worker".into(),
                kind: "blocker".into(),
                text: "阻塞：等待接口".into(),
            },
            crate::store::SwarmBoardNoteEntry {
                seq: 5,
                ts: "2026-12-31T10:08:00Z".into(),
                from_task_id: Some("task-sb-w1".into()),
                from_name: "Worker".into(),
                from_role: "worker".into(),
                kind: "brief".into(),
                text: "简报说明".into(),
            },
            crate::store::SwarmBoardNoteEntry {
                seq: 6,
                ts: "2026-12-31T10:09:00Z".into(),
                from_task_id: Some("task-sb-w1".into()),
                from_name: "Worker".into(),
                from_role: "worker".into(),
                kind: "handoff".into(),
                text: "交接说明".into(),
            },
            crate::store::SwarmBoardNoteEntry {
                seq: 7,
                ts: "2026-12-31T10:10:00Z".into(),
                from_task_id: Some("task-sb-w1".into()),
                from_name: "Worker".into(),
                from_role: "worker".into(),
                kind: "review_ok".into(),
                text: "评审通过".into(),
            },
        ];
        let html = render_embedded_board_panel(&store);
        let p1 = html.find("[#1]").expect("seq 1");
        let p2 = html.find("[#2]").expect("seq 2");
        assert!(p1 < p2, "message stream must be chronological: {html}");
        assert!(html.contains(">委派<"), "{html}");
        assert!(html.contains(">交付<"), "{html}");
        assert!(html.contains("TKT-42"), "{html}");
        assert!(html.contains(r#"data-msg-kind="assign" data-msg-assign-done="1""#), "{html}");
        assert!(html.contains(r#"data-msg-kind="done" data-msg-assign-done="1""#), "{html}");
        for non_ad in ["progress", "blocker", "brief", "handoff", "review_ok"] {
            assert!(
                html.contains(&format!(r#"data-msg-kind="{non_ad}" data-msg-assign-done="0""#)),
                "kind `{non_ad}` must have assign_done=0 to match BOARD_MESSAGE_KIND_TABLE: {html}"
            );
        }
        assert!(html.contains(r#"data-msg-mentions-me="1""#), "{html}");
        assert!(!html.contains("ha-board-grid"), "{html}");
        assert!(!html.contains("ha-board-lane"), "{html}");
    }
}
