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

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::{
    render_batch_triage_list, render_bento_grid, render_count_pill, render_dot_label,
    render_hairline_table, render_history_task_tree_item_html, render_live_task_tree_html,
    render_pill_tab_strip, render_planar_group_box, render_task_action_card,
    render_tool_trace_fold, render_unified_diff_card, BatchTriageConfig, BentoTileSpec,
    PlanarGroupRow, TabOption, ToolTraceItem, TriageItemRow,
};
use crate::ops::{
    build_raw_media_url, build_task_tree_nodes, classify_task_timeline_bucket, escape_html,
    is_task_currently_active, project_task_board_lane, render_safe_markdown_html,
    ui_l0_dom_projection, ui_l0_view_guard, BoardLaneId, DrawerKind, PrimaryScene,
    TaskTimelineBucket, UiL0DomProjection, UiL0ViewGuard, UiV2ChipPolicyTable,
    UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use crate::store::UiV2AppStore;
use ha_types::{SubagentRole, TaskSnapshot, TaskStatus};
use std::collections::BTreeMap;

const ALL_PANEL_TABS: &[TabOption<'static>] = &[
    TabOption {
        key: "board",
        label: "Board 五泳道",
    },
    TabOption {
        key: "history",
        label: "任务历史",
    },
    TabOption {
        key: "graph",
        label: "Graph 拓扑",
    },
    TabOption {
        key: "design",
        label: "Design 群聊",
    },
    TabOption {
        key: "overview",
        label: "Overview 总览",
    },
    TabOption {
        key: "bugs",
        label: "Bugs 账本",
    },
    TabOption {
        key: "tickets",
        label: "Tickets 留痕",
    },
    TabOption {
        key: "members",
        label: "Members 成员",
    },
    TabOption {
        key: "patrol",
        label: "Patrol 巡检",
    },
    TabOption {
        key: "browser",
        label: "Browser 接管",
    },
    TabOption {
        key: "inbox",
        label: "Inbox 寻址",
    },
    TabOption {
        key: "memory",
        label: "Memory 记忆",
    },
    TabOption {
        key: "stats",
        label: "Stats 算力",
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
    match input.kind {
        DrawerKind::BentoHub => Ok(render_bento_hub(store)),
        DrawerKind::MediaPreview => Ok(render_media_preview(store)),
        DrawerKind::HtmlPreview => Ok(render_html_preview(store)),
        DrawerKind::MarkdownPreview => Ok(render_markdown_preview(store)),
        DrawerKind::ChangesDiff => Ok(render_changes_diff_drawer(store)),
        _ => Ok(render_tabbed_panel(store, &store.drawer.active_panel_tab)),
    }
}

fn scoped_tasks_for_panel(store: &UiV2AppStore) -> Vec<&TaskSnapshot> {
    let is_global_scope = store.scene == PrimaryScene::CeoOriginHome
        || store.active_agent_key.starts_with("global:")
        || store.active_project_id.is_empty();
    store
        .sse_store
        .tasks()
        .values()
        .filter(|t| {
            is_global_scope
                || store.task_belongs_to_project(t, &store.active_project_id)
                || t.agent_key.as_deref() == Some(store.active_agent_key.as_str())
        })
        .collect()
}

fn render_bento_hub(store: &UiV2AppStore) -> String {
    let open_bugs = store.bugs.iter().filter(|b| !b.dispatched).count();
    let bug_dot = if open_bugs > 0 {
        DotSemantic::Abnormal
    } else {
        DotSemantic::Normal
    };

    let mut out = String::with_capacity(4400);
    if store.scene == PrimaryScene::CeoOriginHome {
        out.push_str(
            r#"<div class="settings-sec-label"><span>CEO 全局统筹百宝箱</span><span>全局总控</span></div>"#,
        );
        let global_tiles = vec![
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
                title: "跨机算力与用量统计".into(),
                subtitle: format!("{} 台主机在线 · Token 明细", store.hosts.len().max(1)),
                icon: IconId::PanelStats,
                dot: DotSemantic::Normal,
                action_hint: Some("监控 ›".into()),
            },
            BentoTileSpec {
                key: "inbox".into(),
                title: "跨机通讯与目录".into(),
                subtitle: "跨 Agent 消息 · 工作区 CRUD".into(),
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
        out.push_str(&render_bento_grid("data-goto-panel", &global_tiles));
    }

    let proj_name = if store.active_project_id.is_empty() {
        "全局工作台".to_string()
    } else {
        store.project_display_name(Some(&store.active_project_id), None)
    };
    out.push_str(&format!(
        r#"<div class="settings-sec-label" style="margin-top:12px;"><span>项目工作台面板（{}）</span><span>不中断对话</span></div>"#,
        escape_html(&proj_name)
    ));

    let project_tiles = vec![
        BentoTileSpec {
            key: "board".into(),
            title: "Board 五泳道看板".into(),
            subtitle: "执行中 / 待验收 / 阻塞".into(),
            icon: IconId::PanelBoard,
            dot: DotSemantic::Normal,
            action_hint: Some("展开 ›".into()),
        },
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
            title: "Graph 拓扑调用链".into(),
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
            title: "Tickets 工单留痕".into(),
            subtitle: "新建/完结工单 · ReviewReceipt".into(),
            icon: IconId::PanelTickets,
            dot: DotSemantic::Normal,
            action_hint: Some("查看 ›".into()),
        },
        BentoTileSpec {
            key: "overview".into(),
            title: "Overview 项目总览".into(),
            subtitle: "目录 / 暂停恢复 / 活跃任务".into(),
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
            title: "Browser 画面接管".into(),
            subtitle: "实时帧预览 · 页面内人工接管".into(),
            icon: IconId::PanelBrowser,
            dot: DotSemantic::None,
            action_hint: Some("接管 ›".into()),
        },
        BentoTileSpec {
            key: "inbox".into(),
            title: "Inbox 寻址与工作区".into(),
            subtitle: "跨 Agent 通讯 · 目录白名单".into(),
            icon: IconId::PanelInbox,
            dot: DotSemantic::None,
            action_hint: Some("管理 ›".into()),
        },
    ];
    out.push_str(&render_bento_grid("data-goto-panel", &project_tiles));
    out
}

fn render_tabbed_panel(store: &UiV2AppStore, raw_tab: &str) -> String {
    let active_tab = if ALL_PANEL_TABS.iter().any(|t| t.key == raw_tab) {
        raw_tab
    } else {
        "board"
    };
    let mut out = String::with_capacity(6800);
    out.push_str(&render_pill_tab_strip("data-goto-panel", ALL_PANEL_TABS, active_tab));
    out.push_str(r#"<div class="panel-tab-body" style="margin-top:12px;">"#);

    let scoped_tasks = scoped_tasks_for_panel(store);

    match active_tab {
        "board" => {
            let mut attn_tasks: Vec<&TaskSnapshot> = Vec::new();
            let mut run_tasks: Vec<&TaskSnapshot> = Vec::new();
            let mut wait_tasks: Vec<&TaskSnapshot> = Vec::new();
            let mut done_tasks: Vec<&TaskSnapshot> = Vec::new();
            let mut arch_tasks: Vec<&TaskSnapshot> = Vec::new();

            for &t in &scoped_tasks {
                match (classify_task_timeline_bucket(t), project_task_board_lane(t)) {
                    (TaskTimelineBucket::Archived, _) | (_, BoardLaneId::Archived) => {
                        arch_tasks.push(t)
                    }
                    (TaskTimelineBucket::Attention, _) => attn_tasks.push(t),
                    (TaskTimelineBucket::History, _) | (_, BoardLaneId::Completed) => {
                        done_tasks.push(t)
                    }
                    (_, BoardLaneId::ReadyForReview) => attn_tasks.push(t),
                    (_, BoardLaneId::Running) => run_tasks.push(t),
                    (_, BoardLaneId::Waiting) => wait_tasks.push(t),
                }
            }

            for (label, list, dot) in [
                (
                    "待拍板 / 阻塞",
                    &attn_tasks,
                    if attn_tasks.is_empty() {
                        DotSemantic::None
                    } else {
                        DotSemantic::Abnormal
                    },
                ),
                (
                    BoardLaneId::Running.label(),
                    &run_tasks,
                    if run_tasks.is_empty() {
                        DotSemantic::None
                    } else {
                        DotSemantic::Normal
                    },
                ),
                (BoardLaneId::Waiting.label(), &wait_tasks, DotSemantic::None),
            ] {
                out.push_str(&format!(
                    r#"<div class="settings-sec-label"><span>{label}</span><span>{}</span></div>"#,
                    render_count_pill(&format!("{}", list.len()), dot)
                ));
                if list.is_empty() {
                    out.push_str(
                        r#"<div class="group-box" style="padding:10px 14px;font-size:12px;color:var(--text-2);">当前泳道无任务</div>"#,
                    );
                } else {
                    let tree = build_task_tree_nodes(list);
                    out.push_str(&render_live_task_tree_html(&tree, false));
                }
            }

            for (label, fold_key, list) in [
                (BoardLaneId::Completed.label(), "board_lane:completed", &done_tasks),
                (BoardLaneId::Archived.label(), "board_lane:archived", &arch_tasks),
            ] {
                let is_open = store.folds.is_open(fold_key);
                let glyph = if is_open { "▾" } else { "▸" };
                let hint = if is_open { "收起" } else { "展开" };
                out.push_str(&format!(
                    r#"<button type="button" class="fold-trigger" data-toggle-fold="{fold_key}" aria-expanded="{is_open}"><span>{glyph} {label}（{}）</span><span>{hint}</span></button>"#,
                    list.len()
                ));
                if is_open {
                    if list.is_empty() {
                        out.push_str(
                            r#"<div class="group-box" style="padding:10px 14px;font-size:12px;color:var(--text-2);">当前泳道无任务</div>"#,
                        );
                    } else {
                        let tree = build_task_tree_nodes(list);
                        for node in &tree {
                            out.push_str(&render_history_task_tree_item_html(node, &store.folds));
                        }
                    }
                }
            }
        }
        "history" => {
            let hist_tasks: Vec<&TaskSnapshot> = scoped_tasks
                .iter()
                .copied()
                .filter(|t| {
                    matches!(
                        classify_task_timeline_bucket(t),
                        TaskTimelineBucket::History | TaskTimelineBucket::Archived
                    )
                })
                .collect();
            if hist_tasks.is_empty() {
                out.push_str(
                    r#"<div class="group-box" style="padding:14px;font-size:12.5px;color:var(--text-2);">当前作用域暂无已完成任务历史</div>"#,
                );
            } else if store.scene == PrimaryScene::CeoOriginHome
                || store.active_agent_key.starts_with("global:")
                || store.active_project_id.is_empty()
            {
                let mut grouped: BTreeMap<String, Vec<&TaskSnapshot>> = BTreeMap::new();
                for t in hist_tasks {
                    let pname = store
                        .project_display_name(t.project_id.as_deref(), t.agent_key.as_deref());
                    grouped.entry(pname).or_default().push(t);
                }
                for (pname, group_tasks) in grouped {
                    let tree = build_task_tree_nodes(&group_tasks);
                    out.push_str(&format!(
                        r#"<div class="hist-group-head"><span>{}</span><span style="color:var(--text-2);">{}</span></div>"#,
                        escape_html(&pname),
                        tree.len()
                    ));
                    for node in &tree {
                        out.push_str(&render_history_task_tree_item_html(node, &store.folds));
                    }
                }
            } else {
                let tree = build_task_tree_nodes(&hist_tasks);
                out.push_str(&format!(
                    r#"<div class="hist-group-head"><span>已完成与已归档任务</span><span style="color:var(--text-2);">{}</span></div>"#,
                    tree.len()
                ));
                for node in &tree {
                    out.push_str(&render_history_task_tree_item_html(node, &store.folds));
                }
            }
        }
        "graph" => {
            let worker_cnt = scoped_tasks
                .iter()
                .filter(|t| t.subagent_role == Some(SubagentRole::Worker))
                .count();
            let rev_cnt = scoped_tasks
                .iter()
                .filter(|t| t.subagent_role == Some(SubagentRole::Reviewer))
                .count();
            let aud_cnt = scoped_tasks
                .iter()
                .filter(|t| t.subagent_role == Some(SubagentRole::Auditor))
                .count();
            let rev_alert = scoped_tasks.iter().any(|t| {
                t.subagent_role == Some(SubagentRole::Reviewer)
                    && matches!(
                        t.status,
                        TaskStatus::ReadyForReview | TaskStatus::Failed | TaskStatus::Blocked
                    )
            });
            let rev_fill = if rev_alert { "#ef4444" } else { "#22c55e" };

            out.push_str(&format!(
                r##"<div class="settings-sec-label"><span>Agent 委派拓扑与状态脉冲</span><span>DAG ({})</span></div><div class="group-box" style="padding:14px;"><svg viewBox="0 0 340 132" width="100%" height="132" fill="none" aria-label="Agent 调用拓扑图"><rect x="8" y="44" width="94" height="44" rx="10" fill="#1e1e1e" stroke="#ffffff" stroke-width="1.4"/><circle cx="22" cy="66" r="3.5" fill="#22c55e"/><text x="32" y="63" fill="#ffffff" font-size="11" font-weight="600">Explicit</text><text x="32" y="77" fill="#9e9e9e" font-size="9.5">交互主控</text><path d="M102 58 L138 32 M102 74 L138 100" stroke="#7a7a7a" stroke-width="1.4"/><rect x="138" y="10" width="96" height="42" rx="10" fill="#181818" stroke="#9e9e9e" stroke-width="1.2"/><circle cx="152" cy="31" r="3.5" fill="#22c55e"/><text x="162" y="28" fill="#ffffff" font-size="10.5">Worker ({worker_cnt})</text><text x="162" y="42" fill="#9e9e9e" font-size="9">执行编队</text><rect x="138" y="80" width="96" height="42" rx="10" fill="#181818" stroke="#ffffff" stroke-width="1.3"/><circle cx="152" cy="101" r="3.5" fill="{rev_fill}"/><text x="162" y="98" fill="#ffffff" font-size="10.5">Reviewer ({rev_cnt})</text><text x="162" y="112" fill="#d6d6d6" font-size="9">独立门禁</text><path d="M234 31 L262 64 M234 101 L262 68" stroke="#7a7a7a" stroke-width="1.3"/><rect x="262" y="45" width="70" height="42" rx="10" fill="#161616" stroke="#7a7a7a" stroke-width="1.2"/><circle cx="275" cy="66" r="3.5" fill="#22c55e"/><text x="284" y="64" fill="#ffffff" font-size="10">Auditor ({aud_cnt})</text><text x="284" y="77" fill="#9e9e9e" font-size="8.8">独立槽位</text></svg></div>"##,
                scoped_tasks.len()
            ));
            if scoped_tasks.is_empty() {
                out.push_str(
                    r#"<div class="group-box" style="padding:12px 14px;font-size:12.5px;color:var(--text-2);">当前作用域暂无委派任务节点</div>"#,
                );
            } else {
                for snap in scoped_tasks {
                    out.push_str(&render_task_action_card(snap));
                }
            }
        }
        "design" => {
            out.push_str(
                r#"<div class="settings-sec-label"><span>新建多模型协同设计群聊 (Design Room)</span><span>POST /api/op/design/new</span></div><div class="group-box"><div class="mono-field-row"><input type="text" id="input-design-title" class="mono-input" placeholder="设计主题（可选，例如：高并发调度器重构）" autocomplete="off" /><div style="display:flex;gap:8px;margin-top:6px;"><input type="text" id="input-design-goal" class="mono-input" style="margin-top:0;flex:1;" placeholder="输入设计目标与核心约束（自动分配 ≥3 模型会审）" autocomplete="off" /><button type="button" class="mini-pill-action" data-bop-form="design-create" style="background:#ffffff;color:#000000;font-weight:650;flex-shrink:0;">+ 创建并启动</button></div></div></div>"#,
            );
            out.push_str(&format!(
                r#"<div class="settings-sec-label"><span>活跃与历史设计会话 ({})</span><span>Sessions</span></div>"#,
                store.design_sessions.len()
            ));
            if !store.design_sessions.is_empty() {
                for d in &store.design_sessions {
                    let did = escape_html(&d.design_id);
                    let doc_btn = match &d.doc_path {
                        Some(p) => format!(
                            r#"<button type="button" class="chip-btn" data-open-md="{}">预览 design.md</button>"#,
                            escape_html(p)
                        ),
                        None => String::new(),
                    };
                    out.push_str(&format!(
                        r#"<div class="group-box" style="padding:12px 14px;"><div style="display:flex;justify-content:space-between;align-items:center;gap:8px;"><strong style="color:#ffffff;font-size:13px;">{}</strong><span style="font-size:11px;color:var(--text-2);">{}</span></div><div style="font-size:12px;color:#d6d6d6;margin-top:4px;">{}</div><div style="display:flex;gap:6px;margin-top:8px;"><input type="text" id="input-design-msg-{did}" class="mono-input" style="margin-top:0;flex:1;" placeholder="输入人类指导并推进下一轮..." autocomplete="off" /><button type="button" class="chip-btn" data-bop-form="design-continue:{did}" style="background:#ffffff;color:#000000;font-weight:650;">推进 ›</button></div><div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;">{doc_btn}<button type="button" class="chip-btn" data-bop="design:{did}:finalize">定稿方案</button><button type="button" class="chip-btn" data-bop="design:{did}:deliver_bug" data-bop-arg1="feature">一键转 Feature 单</button><button type="button" class="chip-btn" data-bop="design:{did}:stop">停止</button></div></div>"#,
                        escape_html(&d.title),
                        escape_html(&d.status),
                        escape_html(&d.summary),
                    ));
                }
            } else if store.live_sync_enabled {
                out.push_str(
                    r#"<div class="group-box" style="padding:14px;font-size:12.5px;color:var(--text-2);">当前项目暂无多模型协同设计会话 · 在上方输入设计目标即可一键拉起会审</div>"#,
                );
            } else {
                out.push_str(
                    r#"<div class="group-box"><div class="group-item is-static" style="flex-direction:column;align-items:flex-start;gap:4px;"><strong style="color:#ffffff;">[Opus 架构师]</strong><span style="font-size:12.5px;color:#d6d6d6;">先冻结 O01~O12 共享基础算子，再抽 MC01~MC10 共享小芯片，禁止大芯片直接拼原生 HTML 或越过 O03 调接口。</span></div></div>"#,
                );
            }
        }
        "overview" => {
            let cwd = store
                .active_project()
                .map(|p| p.cwd.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    (!store.agent_primary_path.is_empty())
                        .then_some(store.agent_primary_path.as_str())
                })
                .unwrap_or("全局总控作用域");
            let mut rows = vec![
                PlanarGroupRow::static_kv(
                    "当前活跃会话",
                    store.session_display_label(&store.active_agent_key),
                    DotSemantic::Normal,
                ),
                PlanarGroupRow::static_kv("工作区主路径", cwd, DotSemantic::Normal),
                PlanarGroupRow::static_kv(
                    "模型路由",
                    format!(
                        "{} · {}",
                        store.provider_model.active_provider, store.provider_model.active_model
                    ),
                    DotSemantic::Normal,
                ),
            ];
            if !store.agent_sandbox_mode.is_empty() {
                rows.push(PlanarGroupRow::static_kv(
                    "沙箱模式",
                    store.agent_sandbox_mode.clone(),
                    DotSemantic::Normal,
                ));
            }
            let mut swarm_card = String::new();
            if let Some(proj) = store.active_project() {
                let pid_esc = escape_html(&proj.id);
                let next_pause = if proj.paused { "false" } else { "true" };
                rows.push(PlanarGroupRow {
                    leading_icon: Some((
                        IconId::ToolGuard,
                        if proj.paused {
                            DotSemantic::Abnormal
                        } else {
                            DotSemantic::Normal
                        },
                    )),
                    title: format!("项目调度状态：{}", proj.name),
                    subtitle: Some("暂停后该项目不再自动拉起新的后台子任务".into()),
                    trailing_text: Some(
                        if proj.paused {
                            "已暂停 · 恢复 ›"
                        } else {
                            "运行中 · 暂停 ›"
                        }
                        .into(),
                    ),
                    trailing_dot: DotSemantic::None,
                    action_attr: Some((
                        "data-bop-proj-pause".into(),
                        format!("{}:{next_pause}", proj.id),
                    )),
                    highlighted: false,
                });

                let cur_high = if proj.high_concurrency { "true" } else { "false" };
                let next_high = if proj.high_concurrency { "false" } else { "true" };
                let cur_berserk = if proj.berserk_mode { "true" } else { "false" };
                let next_berserk = if proj.berserk_mode { "false" } else { "true" };
                let cur_max = proj.max_concurrency.max(1);
                let mut preset_btns = String::new();
                for n in [2u32, 4, 6, 8] {
                    let st = if cur_max == n {
                        "background:#ffffff;color:#000000;font-weight:650;"
                    } else {
                        ""
                    };
                    preset_btns.push_str(&format!(
                        r#"<button type="button" class="chip-btn" data-bop="project:{pid_esc}:update" data-bop-arg1="true" data-bop-arg2="{n}" data-bop-arg3="{cur_berserk}" style="{st}">{n} 并发</button>"#
                    ));
                }
                let high_style = if proj.high_concurrency {
                    "background:#ffffff;color:#000000;font-weight:650;"
                } else {
                    ""
                };
                let berserk_style = if proj.berserk_mode {
                    "background:#ffffff;color:#000000;font-weight:650;"
                } else {
                    ""
                };
                swarm_card = format!(
                    r#"<div class="settings-sec-label"><span>项目级 Swarm 并发与狂暴模式 (project.update)</span><span>上限 {cur_max}</span></div><div class="group-box" style="padding:11px 14px;"><div style="display:flex;flex-wrap:wrap;gap:6px;align-items:center;"><button type="button" class="chip-btn" data-bop="project:{pid_esc}:update" data-bop-arg1="{next_high}" data-bop-arg2="{cur_max}" data-bop-arg3="{cur_berserk}" style="{high_style}">{}</button><button type="button" class="chip-btn" data-bop="project:{pid_esc}:update" data-bop-arg1="{cur_high}" data-bop-arg2="{cur_max}" data-bop-arg3="{next_berserk}" style="{berserk_style}">{}</button>{preset_btns}<button type="button" class="chip-btn" data-bop="project:{pid_esc}:delete" title="从工作区移除此项目（不删除磁盘文件）">移除项目 ×</button></div></div>"#,
                    if proj.high_concurrency {
                        "Swarm 高并发：已开启 ✓"
                    } else {
                        "Swarm 高并发：已关闭"
                    },
                    if proj.berserk_mode {
                        "狂暴模式 (Berserk)：已开启 ✓"
                    } else {
                        "狂暴模式 (Berserk)：已关闭"
                    }
                );
            }
            out.push_str(&render_planar_group_box(&rows));
            out.push_str(&swarm_card);
            let active_overview_tasks: Vec<&TaskSnapshot> = scoped_tasks
                .iter()
                .copied()
                .filter(|t| is_task_currently_active(t))
                .collect();
            let history_overview_count = scoped_tasks.len().saturating_sub(active_overview_tasks.len());
            if !active_overview_tasks.is_empty() {
                out.push_str(
                    r#"<div class="settings-sec-label"><span>当前进行中任务</span><span>Active</span></div>"#,
                );
                let tree = build_task_tree_nodes(&active_overview_tasks);
                out.push_str(&render_live_task_tree_html(&tree, false));
            }
            if history_overview_count > 0 {
                out.push_str(&format!(
                    r#"<button type="button" class="history-footer-link" data-goto-panel="history" style="width:100%;"><span>已完成历史任务（{history_overview_count} 项）</span><span>查看任务历史 ›</span></button>"#
                ));
            }
        }
        "bugs" => {
            out.push_str(
                r#"<div class="settings-sec-label"><span>快速登记新缺陷 / 需求 (Bug & Feature Ledger)</span><span>Create</span></div><div class="group-box"><div class="mono-field-row"><div style="display:flex;gap:6px;"><select id="input-bug-sev" class="mono-input" style="margin-top:0;width:82px;"><option value="P0">P0</option><option value="P1" selected>P1</option><option value="P2">P2</option><option value="P3">P3</option></select><select id="input-bug-kind" class="mono-input" style="margin-top:0;width:98px;"><option value="bug" selected>Bug</option><option value="feature">Feature</option></select><input type="text" id="input-bug-title" class="mono-input" style="margin-top:0;flex:1;" placeholder="输入缺陷或需求标题..." autocomplete="off" /><button type="button" class="mini-pill-action" data-bop-form="bug-create" style="background:#ffffff;color:#000000;font-weight:650;flex-shrink:0;">+ 登记</button></div></div></div>"#,
            );
            let rows: Vec<TriageItemRow> = store
                .bugs
                .iter()
                .map(|b| TriageItemRow {
                    id: b.id.clone(),
                    tag_prefix: format!("[{} · {}]", b.severity, b.id),
                    title: b.title.clone(),
                    subtitle: Some(b.source_note.clone()),
                    right_badge: Some(if b.dispatched { "已派发" } else { "待派发" }.into()),
                    dot: if b.dispatched {
                        DotSemantic::Normal
                    } else {
                        DotSemantic::Abnormal
                    },
                })
                .collect();
            let cfg = BatchTriageConfig {
                domain_key: "bugs",
                empty_ok_message: "当前账本无待修缺陷",
                primary_submit_label: "批量派发给空闲 Worker 自动修复",
                secondary_reject_label: None,
                top_n_shortcut_label: Some("按 P0→P3 选中前 5 项待派发"),
            };
            out.push_str(&render_batch_triage_list(&cfg, &store.bug_selection, &rows));

            let dispatched_bugs: Vec<_> = store.bugs.iter().filter(|b| b.dispatched).take(8).collect();
            if !dispatched_bugs.is_empty() {
                out.push_str(
                    r#"<div class="settings-sec-label"><span>已派发 / 已关闭项（点击可重开）</span><span>Reopen</span></div>"#,
                );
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
                out.push_str(&render_planar_group_box(&reopen_rows));
            }
        }
        "tickets" => {
            out.push_str(
                r#"<div class="settings-sec-label"><span>新建结构化工单 (Ticket)</span><span>Create</span></div><div class="group-box"><div class="mono-field-row"><div style="display:flex;gap:6px;"><select id="input-ticket-kind" class="mono-input" style="margin-top:0;width:108px;"><option value="feature" selected>Feature</option><option value="bug">Bug</option><option value="dev">Dev</option><option value="work">Work</option><option value="debug">Debug</option><option value="discussion">Discussion</option><option value="search">Search</option></select><input type="text" id="input-ticket-title" class="mono-input" style="margin-top:0;flex:1;" placeholder="输入工单目标与验收条件..." autocomplete="off" /><button type="button" class="mini-pill-action" data-bop-form="ticket-create" style="background:#ffffff;color:#000000;font-weight:650;flex-shrink:0;">+ 新建工单</button></div></div></div>"#,
            );
            if !store.tickets.is_empty() {
                out.push_str(
                    r#"<div class="settings-sec-label"><span>结构化工单留痕（查看关联任务 / 完结 / 审计）</span><span>Tickets</span></div>"#,
                );
                for t in &store.tickets {
                    let is_done = t.status == "resolved" || t.status == "closed";
                    let dot = if is_done {
                        DotSemantic::Normal
                    } else {
                        DotSemantic::Abnormal
                    };
                    let tkt_id = escape_html(&t.ticket_id);
                    let mut btns = String::new();
                    if let Some(ref tid) = t.task_id {
                        btns.push_str(&format!(
                            r#"<button type="button" class="chip-btn" data-drill-task="{}">任务详情 ›</button>"#,
                            escape_html(tid)
                        ));
                    }
                    if let Some(ref ak) = t.owner_agent_key {
                        btns.push_str(&format!(
                            r#"<button type="button" class="chip-btn" data-select-session="{}">进入会话 ›</button>"#,
                            escape_html(ak)
                        ));
                    }
                    if !is_done {
                        btns.push_str(&format!(
                            r#"<button type="button" class="chip-btn" data-bop="ticket:{tkt_id}:resolve" style="background:#ffffff;color:#000000;font-weight:600;">完结工单</button><button type="button" class="chip-btn" data-bop="ticket:{tkt_id}:audit">独立审计</button>"#
                        ));
                    }
                    out.push_str(&format!(
                        r#"<div class="group-box" style="padding:11px 14px;"><div style="display:flex;justify-content:space-between;align-items:center;gap:8px;"><span style="font-weight:600;color:#ffffff;font-size:13px;">{} · {}</span>{}</div><div style="font-size:12px;color:var(--text-2);margin-top:4px;">{}</div><div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;">{btns}</div></div>"#,
                        tkt_id,
                        escape_html(&t.title),
                        render_dot_label(dot, &t.status, false),
                        escape_html(&t.summary)
                    ));
                }
            }

            let receipt_tasks: Vec<_> = scoped_tasks
                .iter()
                .copied()
                .filter(|t| !t.review_receipts.is_empty() || t.ticket_id.is_some())
                .collect();
            if !receipt_tasks.is_empty() {
                out.push_str(
                    r#"<div class="settings-sec-label"><span>关联验收凭证任务 (ReviewReceipts)</span><span>Receipts</span></div>"#,
                );
                for snap in receipt_tasks {
                    out.push_str(&render_task_action_card(snap));
                }
            } else if store.tickets.is_empty() {
                out.push_str(
                    r#"<div class="group-box" style="padding:14px;font-size:12.5px;color:var(--text-2);">当前作用域暂无关联工单或 ReviewReceipt 凭证</div>"#,
                );
            }
        }
        "members" => {
            if let Some(proj) = store.active_project() {
                let pname = store.project_display_name(Some(&proj.id), None);
                out.push_str(&format!(
                    r#"<div class="settings-sec-label"><span>项目角色会话（{} · 点击进入会话或停止推理）</span><span>Project</span></div>"#,
                    escape_html(&pname)
                ));
                for ag in &proj.agents {
                    let is_cur = ag.key == store.active_agent_key;
                    let ak_esc = escape_html(&ag.key);
                    let role_label = store.role_display_for_agent(&ag.key);
                    out.push_str(&format!(
                        r#"<div class="group-box" style="padding:10px 14px;display:flex;align-items:center;justify-content:space-between;gap:8px;"><div><div style="font-weight:600;color:#ffffff;font-size:13px;">{}</div><div style="font-size:11.5px;color:var(--text-2);">{}</div></div><div style="display:flex;gap:6px;"><button type="button" class="chip-btn" data-bop="runtime:{ak_esc}:stop_agent">停止执行</button><button type="button" class="chip-btn" data-select-session="{ak_esc}" style="{}">{}</button></div></div>"#,
                        escape_html(&role_label),
                        escape_html(&pname),
                        if is_cur {
                            "background:#ffffff;color:#000000;font-weight:650;"
                        } else {
                            ""
                        },
                        if is_cur { "当前会话" } else { "进入会话 ›" }
                    ));
                }
            }

            if !store.global_agents.is_empty() {
                out.push_str(
                    r#"<div class="settings-sec-label"><span>全局常驻角色会话（点击直接进入会话）</span><span>Global</span></div>"#,
                );
                let global_rows: Vec<PlanarGroupRow> = store
                    .global_agents
                    .iter()
                    .map(|ag| {
                        let is_cur = ag.key == store.active_agent_key;
                        let role_label = store.role_display_for_agent(&ag.key);
                        PlanarGroupRow {
                            leading_icon: Some((
                                IconId::CeoHome,
                                if is_cur {
                                    DotSemantic::Normal
                                } else {
                                    DotSemantic::None
                                },
                            )),
                            title: role_label,
                            subtitle: Some("全局总控".to_string()),
                            trailing_text: Some(
                                if is_cur { "当前会话" } else { "进入会话 ›" }.to_string(),
                            ),
                            trailing_dot: DotSemantic::None,
                            action_attr: Some(("data-select-session".into(), ag.key.clone())),
                            highlighted: is_cur,
                        }
                    })
                    .collect();
                out.push_str(&render_planar_group_box(&global_rows));
            }
        }
        "patrol" => {
            if !store.patrol_items.is_empty() {
                out.push_str(
                    r#"<div class="settings-sec-label"><span>定时巡检任务与事件池（点击可立即触发巡检）</span><span>Patrol</span></div>"#,
                );
                let mut job_rows: Vec<PlanarGroupRow> = Vec::new();
                let mut event_traces: Vec<ToolTraceItem> = Vec::new();
                for p in &store.patrol_items {
                    if let Some(ref jid) = p.job_id {
                        job_rows.push(PlanarGroupRow::interactive(
                            Some((IconId::PanelPatrol, p.dot)),
                            p.title.clone(),
                            Some(p.subtitle.clone()),
                            "立即触发 ›",
                            "data-bop",
                            format!("patrol:{jid}:trigger"),
                        ));
                    } else {
                        event_traces.push(ToolTraceItem {
                            tool_name: p.title.clone(),
                            target_summary: p.subtitle.clone(),
                            dot: p.dot,
                            status_text: if p.dot == DotSemantic::Abnormal {
                                "告警".to_string()
                            } else {
                                "正常".to_string()
                            },
                        });
                    }
                }
                if !job_rows.is_empty() {
                    out.push_str(&render_planar_group_box(&job_rows));
                }
                if !event_traces.is_empty() {
                    out.push_str(
                        r#"<div class="settings-sec-label"><span>近期巡检轨迹折叠详情</span><span>Trace</span></div>"#,
                    );
                    out.push_str(&render_tool_trace_fold(
                        "patrol_trace",
                        &store.folds,
                        &event_traces,
                    ));
                }
            } else if store.live_sync_enabled {
                out.push_str(
                    r#"<div class="group-box" style="padding:14px;font-size:12.5px;color:var(--text-2);">守护进程巡检池运行正常 · 当前无异常告警事件</div>"#,
                );
            } else {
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
                out.push_str(&render_planar_group_box(&rows));
            }
        }
        "browser" => {
            let bs = &store.browser_state;
            let is_human = bs.control_mode == "human_control";
            let mode_text = if bs.session_id.is_empty() {
                "空闲 · 输入网址新建会话"
            } else if is_human {
                "人工接管中（点击下方画面直接转发点击）"
            } else {
                "观察模式 · Agent 控制"
            };
            let takeover_lbl = if is_human {
                "完成并交还 Agent"
            } else {
                "请求人工接管"
            };
            out.push_str(&format!(
                r#"<div class="group-box" style="padding:14px;"><div style="display:flex;justify-content:space-between;align-items:center;gap:8px;margin-bottom:10px;"><span style="font-weight:600;color:#ffffff;">nn-browser 视口接管 ({})</span>{}</div><div style="display:flex;gap:6px;margin-bottom:10px;"><input type="text" id="input-browser-url" class="mono-input" style="margin-top:0;flex:1;" value="{}" placeholder="输入网址打开或导航..." autocomplete="off" /><button type="button" class="mini-pill-action" data-bop-form="browser-open" style="background:#ffffff;color:#000000;font-weight:650;flex-shrink:0;">打开 / 导航</button></div>"#,
                escape_html(&bs.device),
                render_dot_label(
                    if is_human {
                        DotSemantic::Abnormal
                    } else {
                        DotSemantic::Normal
                    },
                    mode_text,
                    true
                ),
                escape_html(&bs.url)
            ));
            if let Some(ref data_url) = bs.frame_data_url {
                out.push_str(&format!(
                    r#"<div style="border-radius:10px;overflow:hidden;border:1px solid var(--line-1);background:#000000;"><img id="ha-v2-browser-img" src="{}" alt="浏览器实时视口" data-br-w="{}" data-br-h="{}" data-br-human="{}" style="display:block;width:100%;cursor:{};" /></div>"#,
                    escape_html(data_url),
                    bs.width,
                    bs.height,
                    if is_human { "1" } else { "0" },
                    if is_human { "crosshair" } else { "default" }
                ));
            } else {
                out.push_str(
                    r#"<div style="padding:20px;border-radius:10px;background:#0d0d0d;border:1px solid rgba(255,255,255,0.08);font-size:12.5px;color:#a0a0a0;text-align:center;">当前暂无活动浏览器视口画面 · 输入网址点击「打开 / 导航」或点击下方「刷新画面」同步现有 Agent 会话</div>"#,
                );
            }
            out.push_str(&format!(
                r#"<div style="margin-top:10px;display:flex;flex-wrap:wrap;justify-content:flex-end;gap:8px;"><button type="button" class="chip-btn" data-bop="browser:local:frame">{}<span>刷新画面</span></button><button type="button" class="chip-btn" data-bop="browser:local:takeover" style="background:#ffffff;color:#000000;font-weight:650;">{takeover_lbl}</button><button type="button" class="chip-btn" data-bop="browser:local:close">关闭会话</button></div></div>"#,
                render_icon_svg(IconId::PanelBrowser, 13, DotSemantic::None)
            ));
        }
        "inbox" => {
            let proj_exp = store
                .active_project()
                .map(|p| p.explicit_agent_key.clone())
                .unwrap_or_else(|| store.active_agent_key.clone());
            let mut addr_rows = vec![PlanarGroupRow::interactive(
                Some((IconId::CeoHome, DotSemantic::Normal)),
                "CEO 全局寻址键",
                Some(store.ceo_agent_key.clone()),
                "进入会话 ›",
                "data-select-session",
                store.ceo_agent_key.clone(),
            )];
            if proj_exp != store.ceo_agent_key && !proj_exp.is_empty() {
                addr_rows.push(PlanarGroupRow::interactive(
                    Some((IconId::ActFolder, DotSemantic::Normal)),
                    "当前项目交互主会话键",
                    Some(proj_exp.clone()),
                    "进入会话 ›",
                    "data-select-session",
                    proj_exp.clone(),
                ));
            }
            out.push_str(
                r#"<div class="settings-sec-label"><span>跨 Agent 寻址直达与消息投递 (agent.comm)</span><span>Addressing</span></div>"#,
            );
            out.push_str(&render_planar_group_box(&addr_rows));
            out.push_str(&format!(
                r#"<div class="group-box"><div class="mono-field-row"><div style="font-size:11.5px;color:var(--text-2);">跨 Agent 定向协同投递（从 `{}` 发送至目标会话键）</div><div style="display:flex;gap:6px;margin-top:6px;"><input type="text" id="input-comm-to" class="mono-input" style="margin-top:0;width:150px;" value="{}" placeholder="目标如 global:auditor" autocomplete="off" /><input type="text" id="input-comm-body" class="mono-input" style="margin-top:0;flex:1;" placeholder="输入协同消息内容..." autocomplete="off" /><button type="button" class="mini-pill-action" data-bop-form="agent-comm" style="background:#ffffff;color:#000000;font-weight:650;flex-shrink:0;">投递 ›</button></div></div></div>"#,
                escape_html(&store.active_agent_key),
                escape_html(&proj_exp)
            ));

            out.push_str(
                r#"<div class="settings-sec-label"><span>当前会话免审批安全目录白名单</span><span>Allowed Paths</span></div><div class="group-box">"#,
            );
            if store.allowed_paths.is_empty() {
                let fallback_p = store
                    .active_project()
                    .map(|p| p.cwd.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("默认受工作区目录沙箱保护");
                out.push_str(&format!(
                    r#"<div class="group-item is-static"><span style="font-family:var(--font-mono);font-size:12px;color:#d6d6d6;">{}</span></div>"#,
                    escape_html(fallback_p)
                ));
            } else {
                for p in &store.allowed_paths {
                    let p_esc = escape_html(p);
                    out.push_str(&format!(
                        r#"<div class="group-item is-static"><span style="font-family:var(--font-mono);font-size:12px;color:#ffffff;word-break:break-all;">{p_esc}</span><button type="button" class="text-link-mini" data-bop="agent:local:remove_path" data-bop-arg1="{p_esc}">移除 ×</button></div>"#
                    ));
                }
            }
            out.push_str(
                r#"<div class="mono-field-row"><div style="font-size:11.5px;color:var(--text-2);">新增免审批目录绝对路径</div><div style="display:flex;gap:8px;margin-top:6px;"><input type="text" id="input-allowed-path" class="mono-input" style="margin-top:0;flex:1;" placeholder="/Volumes/extension/code/..." autocomplete="off" /><button type="button" class="mini-pill-action" data-ui-act="add-allowed-path" style="background:#ffffff;color:#000000;font-weight:650;flex-shrink:0;">授权目录</button></div></div></div>"#,
            );

            if !store.workspaces.is_empty() {
                out.push_str(
                    r#"<div class="settings-sec-label"><span>已注册工作空间管理（新建子项目 / 移除列表）</span><span>Workspaces</span></div>"#,
                );
                for ws in &store.workspaces {
                    let wid = escape_html(&ws.id);
                    out.push_str(&format!(
                        r#"<div class="group-box" style="padding:10px 14px;"><div style="display:flex;justify-content:space-between;align-items:center;gap:8px;"><strong style="color:#ffffff;font-size:13px;">{}</strong><button type="button" class="text-link-mini" data-bop="workspace:{wid}:delete">移除工作区 ×</button></div><div style="font-size:11.5px;color:var(--text-2);font-family:var(--font-mono);margin-top:2px;">{}</div><div style="display:flex;gap:6px;margin-top:8px;"><input type="text" id="input-proj-name-{wid}" class="mono-input" style="margin-top:0;flex:1;" placeholder="在此工作区下新建项目（可留空自动命名）" autocomplete="off" /><button type="button" class="chip-btn" data-bop-form="project-create:{wid}">+ 新建项目</button></div></div>"#,
                        escape_html(&ws.name),
                        escape_html(&ws.cwd)
                    ));
                }
            }

            out.push_str(
                r#"<div class="settings-sec-label"><span>注册新工作空间 (Workspace)</span><span>POST /api/op/workspace/new</span></div><div class="group-box"><div class="mono-field-row"><div style="font-size:11.5px;color:var(--text-2);">工作区名称（可选，留空自动取目录名）</div><input type="text" id="input-ws-name" class="mono-input" placeholder="例如：my-service" autocomplete="off" /></div><div class="mono-field-row"><div style="font-size:11.5px;color:var(--text-2);">本地代码目录绝对路径 (cwd)</div><div style="display:flex;gap:8px;margin-top:6px;"><input type="text" id="input-ws-cwd" class="mono-input" style="margin-top:0;flex:1;" placeholder="/Volumes/extension/code/my-service" autocomplete="off" /><button type="button" class="mini-pill-action" data-ui-act="create-workspace" style="background:#ffffff;color:#000000;font-weight:650;flex-shrink:0;">+ 注册工作区</button></div></div></div>"#,
            );
        }
        "memory" => {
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
            };
            out.push_str(&render_batch_triage_list(
                &cfg,
                &store.memory_selection,
                &rows,
            ));

            let rec_rows = vec![PlanarGroupRow::interactive(
                Some((IconId::PanelMemory, DotSemantic::Normal)),
                "触发长期记忆全量对账与冲突归并",
                Some("自动扫描重复条目并合并过期约束".into()),
                "立即对账 ›",
                "data-bop",
                "memory:global:reconcile_run",
            )];
            out.push_str(&render_planar_group_box(&rec_rows));

            if !store.stored_memories.is_empty() {
                out.push_str(&format!(
                    r#"<div class="settings-sec-label"><span>已生效长期记忆库 ({})</span><span>Stored</span></div>"#,
                    store.stored_memories.len()
                ));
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
                out.push_str(&render_planar_group_box(&stored_rows));
            }
        }
        "stats" => {
            if let Some(ref kpi) = store.usage_kpis {
                let kpi_rows = vec![
                    PlanarGroupRow::static_kv(
                        "今日总消耗 Token",
                        kpi.total_tokens_label.clone(),
                        DotSemantic::Normal,
                    ),
                    PlanarGroupRow::static_kv(
                        "总调用次数与平均延迟",
                        kpi.calls_label.clone(),
                        DotSemantic::Normal,
                    ),
                    PlanarGroupRow::static_kv(
                        "Prompt 缓存命中率",
                        kpi.cache_hit_label.clone(),
                        DotSemantic::Normal,
                    ),
                    PlanarGroupRow::static_kv(
                        "错误调用次数",
                        kpi.errors_label.clone(),
                        if kpi.errors_label.starts_with("0 ") {
                            DotSemantic::Normal
                        } else {
                            DotSemantic::Abnormal
                        },
                    ),
                ];
                out.push_str(
                    r#"<div class="settings-sec-label"><span>今日 Token 用量与缓存统计 (/api/stats/usage)</span><span>Today</span></div>"#,
                );
                out.push_str(&render_planar_group_box(&kpi_rows));
                if !kpi.by_model_rows.is_empty() {
                    out.push_str(&render_hairline_table(
                        Some("按模型用量与缓存命中明细"),
                        &[
                            "模型".into(),
                            "调用".into(),
                            "总 Token".into(),
                            "缓存".into(),
                        ],
                        &kpi.by_model_rows,
                        None,
                    ));
                }
            }

            let rows_data: Vec<Vec<String>> = if !store.node_metrics.is_empty() {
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
            } else if !store.hosts.is_empty() {
                store
                    .hosts
                    .iter()
                    .map(|h| {
                        vec![
                            h.display_name.clone(),
                            h.lease_role_label.clone(),
                            h.tailscale_host.clone(),
                            if h.online { "正常" } else { "离线" }.to_string(),
                        ]
                    })
                    .collect()
            } else {
                vec![vec![
                    store.conn.account_handle.clone(),
                    "active_ceo".into(),
                    "同步算力指标中...".into(),
                    "在线".into(),
                ]]
            };

            let table = render_hairline_table(
                Some("跨机节点算力与低功耗实时监控"),
                &[
                    "主机节点".into(),
                    "角色".into(),
                    "CPU / 内存".into(),
                    "状态".into(),
                ],
                &rows_data,
                Some(3),
            );
            out.push_str(&table);
            let pwr_rows = vec![
                PlanarGroupRow {
                    leading_icon: Some((IconId::PanelStats, DotSemantic::Normal)),
                    title: "低功耗静默节流模式（保留心跳 · 暂停后台巡检）".into(),
                    subtitle: Some("适合笔记本电池供电或夜间待机".into()),
                    trailing_text: Some(
                        if store.remote_flags.low_power_mode {
                            "已开启 · 关闭"
                        } else {
                            "未开启 · 开启"
                        }
                        .into(),
                    ),
                    trailing_dot: if store.remote_flags.low_power_mode {
                        DotSemantic::Normal
                    } else {
                        DotSemantic::None
                    },
                    action_attr: Some(("data-remote-flag".into(), "low_power".into())),
                    highlighted: false,
                },
                PlanarGroupRow::interactive(
                    Some((IconId::SysProvider, DotSemantic::Normal)),
                    "立即执行全部 Provider 实时探活",
                    Some("校验各模型通道可用性与熔断恢复".into()),
                    "探活 ›",
                    "data-bop",
                    "provider:all:health_probe",
                ),
            ];
            out.push_str(&render_planar_group_box(&pwr_rows));
        }
        _ => {}
    }

    out.push_str("</div>");
    out
}

fn render_media_preview(store: &UiV2AppStore) -> String {
    let target = if store.preview_target.is_empty() {
        "preview.png"
    } else {
        store.preview_target.as_str()
    };
    let raw_url = build_raw_media_url(&store.conn.active_url, target);
    format!(
        r#"<div class="group-box" style="padding:14px;"><div style="font-size:12.5px;color:#d6d6d6;margin-bottom:8px;">原图直览 ({})</div><img src="{}" alt="预览图像" style="width:100%;border-radius:10px;background:#0a0a0a;" /></div>"#,
        escape_html(target),
        escape_html(&raw_url)
    )
}

fn render_html_preview(store: &UiV2AppStore) -> String {
    let target = if store.preview_target.is_empty() {
        "index.html"
    } else {
        store.preview_target.as_str()
    };
    let raw_url = build_raw_media_url(&store.conn.active_url, target);
    format!(
        r#"<div class="group-box" style="padding:14px;"><div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;"><strong style="color:#ffffff;">HTML 隔离沙箱预览</strong><button type="button" class="chip-btn" data-open-ext-url="{}">新标签页打开 ↗</button></div><div style="font-size:12px;color:#a0a0a0;margin-bottom:10px;">资源：<code>{}</code></div><iframe sandbox="allow-scripts" src="{}" title="HTML 预览" style="width:100%;height:420px;border:1px solid var(--line-1);border-radius:10px;background:#ffffff;"></iframe></div>"#,
        escape_html(&raw_url),
        escape_html(target),
        escape_html(&raw_url)
    )
}

fn render_markdown_preview(store: &UiV2AppStore) -> String {
    let title = if store.markdown_preview_title.is_empty() {
        store.preview_target.as_str()
    } else {
        store.markdown_preview_title.as_str()
    };
    format!(
        r#"<div class="group-box" style="padding:14px;"><div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;"><strong style="color:#ffffff;">{}</strong><button type="button" class="chip-btn" data-open-raw-file="{}">下载原文件 ↓</button></div><div class="md-prose" style="color:#eaeaea;font-size:13.5px;line-height:1.68;">{}</div></div>"#,
        escape_html(title),
        escape_html(&store.preview_target),
        render_safe_markdown_html(&store.markdown_preview_content)
    )
}

fn render_changes_diff_drawer(store: &UiV2AppStore) -> String {
    let mut out = String::new();
    out.push_str(
        r#"<div class="settings-sec-label"><span>变更文件集概览</span><span>Workspace Diff</span></div>"#,
    );
    let mut any = false;
    for detail in store.task_details.values() {
        for f in &detail.changed_files {
            any = true;
            out.push_str(&render_unified_diff_card(
                f,
                &detail.status_label,
                &format!("+modified in task {}", detail.task_id),
            ));
        }
    }
    if !any {
        out.push_str(
            r#"<div class="group-box" style="padding:14px;font-size:12.5px;color:var(--text-2);">当前任务或会话暂无已记录的文件变更</div>"#,
        );
    }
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

#[compile_chips(typed)]
pub fn ui_v2_project_global_panels_circuit<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, ProjectGlobalPanelsReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2ProjectGlobalPanelsCircuit",
        "ui_v2_store_ref",
        "project_panels_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "ui_v2_store_ref",
                "project_panels_vm",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "project_panels_vm",
                "project_panels_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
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
    fn renders_bento_hub_and_all_twelve_project_and_global_panels_without_blue() {
        let mut store = UiV2AppStore::new(392);
        store.drawer.drawer_kind = DrawerKind::BentoHub;
        let bento = render_project_global_panels_chip(&store).unwrap();
        assert!(bento.contains("CEO 全局统筹百宝箱"));
        assert!(bento.contains("Board 五泳道看板"));
        assert!(bento.contains("Graph 拓扑调用链"));

        for tab in [
            "board", "history", "graph", "design", "overview", "bugs", "tickets", "members",
            "patrol", "browser", "inbox", "memory", "stats",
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
}
