//! Tier-2 Composite Surface Chip `C6 ProjectGlobalPanelsChip`
//! (`O12 UiCircuit2 + MC01..MC04 + MC06..MC08 + O11`).
//!
//! Renders the bottom multi-modal drawer (or desktop right docked column) covering:
//! - Context-aware Bento Hub (`MC04`): CEO Global 4 views + Project 10 panels;
//! - 12 pill-switched panels (`MC03`): `Board 五泳道` (`MC07 + O11`), `Graph 拓扑`,
//!   `Design 协同群聊`, `Overview 总览`, `Bugs 缺陷账本` (`MC08` Top-5 `P0->P3`),
//!   `Tickets 工单与 ReviewReceipt`, `Members 成员`, `Patrol 2h 巡检`, `Browser 画面接管`,
//!   `Inbox 跨 Agent 通讯与授权目录`, `Memory 全局记忆 Reviewer 审批` (`MC08`),
//!   and `Stats 算力与低功耗监控`;
//! - Sub-drawers for `MediaPreview`, `HtmlPreview`, and `ChangesDiff` (`MC06`).

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::{
    render_batch_triage_list, render_bento_grid, render_count_pill, render_dot_label,
    render_hairline_table, render_pill_tab_strip, render_planar_group_box, render_present_deck_html,
    render_task_action_card, render_unified_diff_card, BatchTriageConfig, BentoTileSpec,
    PlanarGroupRow, PresentItem, TabOption, TriageItemRow,
};
use crate::ops::{
    build_raw_media_url, escape_html, project_task_board_lane, BoardLaneId, DrawerKind,
    PrimaryScene,
};
use crate::store::UiV2AppStore;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

const ALL_PANEL_TABS: &[TabOption<'static>] = &[
    TabOption { key: "board", label: "Board 五泳道" },
    TabOption { key: "graph", label: "Graph 拓扑" },
    TabOption { key: "design", label: "Design 群聊" },
    TabOption { key: "overview", label: "Overview 总览" },
    TabOption { key: "bugs", label: "Bugs 账本" },
    TabOption { key: "tickets", label: "Tickets 留痕" },
    TabOption { key: "members", label: "Members 成员" },
    TabOption { key: "patrol", label: "Patrol 巡检" },
    TabOption { key: "browser", label: "Browser 接管" },
    TabOption { key: "inbox", label: "Inbox 寻址" },
    TabOption { key: "memory", label: "Memory 记忆" },
    TabOption { key: "stats", label: "Stats 算力" },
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
        DrawerKind::ChangesDiff => Ok(render_changes_diff_drawer()),
        _ => Ok(render_tabbed_panel(store, &store.drawer.active_panel_tab)),
    }
}

fn render_bento_hub(store: &UiV2AppStore) -> String {
    let open_bugs = store.bugs.iter().filter(|b| !b.dispatched).count();
    let bug_dot = if open_bugs > 0 {
        DotSemantic::Abnormal
    } else {
        DotSemantic::Normal
    };

    let mut out = String::with_capacity(4200);
    if store.scene == PrimaryScene::CeoOriginHome {
        out.push_str(
            r#"<div class="settings-sec-label"><span>CEO 全局统筹百宝箱</span><span>global:ceo</span></div>"#,
        );
        let global_tiles = vec![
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
                title: "跨机算力与低功耗".into(),
                subtitle: format!("{} 台主机在线 · 负载正常", store.hosts.len()),
                icon: IconId::PanelStats,
                dot: DotSemantic::Normal,
                action_hint: Some("监控 ›".into()),
            },
            BentoTileSpec {
                key: "inbox".into(),
                title: "跨机通讯与目录".into(),
                subtitle: "Agent 寻址与免审批路径".into(),
                icon: IconId::PanelInbox,
                dot: DotSemantic::None,
                action_hint: Some("查看 ›".into()),
            },
            BentoTileSpec {
                key: "patrol".into(),
                title: "全局 2h 定时巡检".into(),
                subtitle: "看门狗与自愈 Playbook".into(),
                icon: IconId::PanelPatrol,
                dot: DotSemantic::Normal,
                action_hint: Some("正常 ›".into()),
            },
        ];
        out.push_str(&render_bento_grid("data-goto-panel", &global_tiles));
    }

    let proj_name = store
        .active_project()
        .map(|p| p.name.as_str())
        .unwrap_or(&store.active_project_id);
    out.push_str(&format!(
        r#"<div class="settings-sec-label" style="margin-top:12px;"><span>项目工作台 10 面板（{}）</span><span>下方抽屉不中断对话</span></div>"#,
        escape_html(proj_name)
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
            subtitle: "Opus + Codex 多模型定案".into(),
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
            subtitle: "ReviewReceipt 验收凭证".into(),
            icon: IconId::PanelTickets,
            dot: DotSemantic::Normal,
            action_hint: Some("查看 ›".into()),
        },
        BentoTileSpec {
            key: "overview".into(),
            title: "Overview 项目总览".into(),
            subtitle: "目录 / 模型覆盖 / 活跃流".into(),
            icon: IconId::PanelOverview,
            dot: DotSemantic::None,
            action_hint: Some("查看 ›".into()),
        },
        BentoTileSpec {
            key: "members".into(),
            title: "Members 成员编队".into(),
            subtitle: "Explicit / Worker / Auditor".into(),
            icon: IconId::PanelMembers,
            dot: DotSemantic::Normal,
            action_hint: Some("查看 ›".into()),
        },
        BentoTileSpec {
            key: "patrol".into(),
            title: "Patrol 巡检自愈".into(),
            subtitle: "7200s 周期 · 零漂移".into(),
            icon: IconId::PanelPatrol,
            dot: DotSemantic::Normal,
            action_hint: Some("查看 ›".into()),
        },
        BentoTileSpec {
            key: "browser".into(),
            title: "Browser 画面接管".into(),
            subtitle: "nn-browser 视口帧流".into(),
            icon: IconId::PanelBrowser,
            dot: DotSemantic::None,
            action_hint: Some("接管 ›".into()),
        },
        BentoTileSpec {
            key: "inbox".into(),
            title: "Inbox 寻址与边界".into(),
            subtitle: "免审批安全目录白名单".into(),
            icon: IconId::PanelInbox,
            dot: DotSemantic::None,
            action_hint: Some("查看 ›".into()),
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
    let mut out = String::with_capacity(4800);
    out.push_str(&render_pill_tab_strip("data-goto-panel", ALL_PANEL_TABS, active_tab));
    out.push_str(r#"<div class="panel-tab-body" style="margin-top:12px;">"#);

    match active_tab {
        "board" => {
            let lanes = [
                BoardLaneId::Running,
                BoardLaneId::ReadyForReview,
                BoardLaneId::Waiting,
                BoardLaneId::Completed,
                BoardLaneId::Archived,
            ];
            for lane in lanes {
                let matched: Vec<_> = store
                    .sse_store
                    .tasks()
                    .values()
                    .filter(|t| project_task_board_lane(t) == lane)
                    .collect();
                let dot = match lane {
                    BoardLaneId::Running => DotSemantic::Normal,
                    BoardLaneId::ReadyForReview if !matched.is_empty() => DotSemantic::Abnormal,
                    BoardLaneId::Waiting if !matched.is_empty() => DotSemantic::Abnormal,
                    _ => DotSemantic::None,
                };
                out.push_str(&format!(
                    r#"<div class="settings-sec-label"><span>{}</span><span>{}</span></div>"#,
                    escape_html(lane.label()),
                    render_count_pill(&format!("{}", matched.len()), dot)
                ));
                if matched.is_empty() {
                    out.push_str(
                        r#"<div class="group-box" style="padding:10px 14px;font-size:12px;color:var(--text-3);">当前泳道无任务</div>"#,
                    );
                } else {
                    for snap in matched {
                        out.push_str(&render_task_action_card(snap));
                    }
                }
            }
        }
        "graph" => {
            out.push_str(
                r##"<div class="settings-sec-label"><span>Agent 委派拓扑与状态脉冲</span><span>DAG</span></div><div class="group-box" style="padding:14px;"><svg viewBox="0 0 340 132" width="100%" height="132" fill="none" aria-label="Agent 调用拓扑图"><rect x="8" y="44" width="94" height="44" rx="10" fill="#1e1e1e" stroke="#ffffff" stroke-width="1.4"/><circle cx="22" cy="66" r="3.5" fill="#22c55e"/><text x="32" y="63" fill="#ffffff" font-size="11" font-weight="600">Explicit</text><text x="32" y="77" fill="#9e9e9e" font-size="9.5">项目交互主控</text><path d="M102 58 L138 32 M102 74 L138 100" stroke="#7a7a7a" stroke-width="1.4"/><rect x="138" y="10" width="96" height="42" rx="10" fill="#181818" stroke="#9e9e9e" stroke-width="1.2"/><circle cx="152" cy="31" r="3.5" fill="#22c55e"/><text x="162" y="28" fill="#ffffff" font-size="10.5">Worker</text><text x="162" y="42" fill="#9e9e9e" font-size="9">C1~C7 芯片组装</text><rect x="138" y="80" width="96" height="42" rx="10" fill="#181818" stroke="#ffffff" stroke-width="1.3"/><circle cx="152" cy="101" r="3.5" fill="#ef4444"/><text x="162" y="98" fill="#ffffff" font-size="10.5">Reviewer</text><text x="162" y="112" fill="#d6d6d6" font-size="9">待人工验收关闭</text><path d="M234 31 L262 64 M234 101 L262 68" stroke="#7a7a7a" stroke-width="1.3"/><rect x="262" y="45" width="70" height="42" rx="10" fill="#161616" stroke="#7a7a7a" stroke-width="1.2"/><circle cx="275" cy="66" r="3.5" fill="#22c55e"/><text x="284" y="64" fill="#ffffff" font-size="10">Auditor</text><text x="284" y="77" fill="#9e9e9e" font-size="8.8">独立槽位</text></svg></div>"##,
            );
            for snap in store.sse_store.tasks().values() {
                out.push_str(&render_task_action_card(snap));
            }
        }
        "design" => {
            out.push_str(
                r#"<div class="settings-sec-label"><span>多模型协同设计群聊 (Design Room)</span><span>达成共识</span></div><div class="group-box"><div class="group-item is-static" style="flex-direction:column;align-items:flex-start;gap:4px;"><strong style="color:#ffffff;">[Opus 架构师]</strong><span style="font-size:12.5px;color:#d6d6d6;">先冻结 O01~O12 共享基础算子，再抽 MC01~MC10 共享小芯片，禁止大芯片直接拼原生 HTML 或越过 O03 调接口。</span></div><div class="group-item is-static" style="flex-direction:column;align-items:flex-start;gap:4px;"><strong style="color:#ffffff;">[Codex 实现官]</strong><span style="font-size:12.5px;color:#d6d6d6;">纯 Rust 编译为无依赖 wasm32-unknown-unknown，体积控制在 350KB 内，四端 WebView 共享离线首屏配网包。</span></div></div>"#,
            );
            let docs = vec![PresentItem::MarkdownFile {
                path: "/Volumes/extension/code/humanagent/docs/ui-v2/README.md".into(),
                label: Some("已归档设计定案：docs/ui-v2/README.md".into()),
            }];
            out.push_str(&render_present_deck_html(&store.conn.active_url, &docs));
        }
        "overview" => {
            let cwd = store
                .active_project()
                .map(|p| p.cwd.as_str())
                .unwrap_or("/Volumes/extension/code/humanagent");
            let rows = vec![
                PlanarGroupRow::static_kv("工作区主路径", cwd, DotSemantic::Normal),
                PlanarGroupRow::static_kv(
                    "项目模型路由",
                    format!(
                        "{} · {}",
                        store.provider_model.active_provider, store.provider_model.active_model
                    ),
                    DotSemantic::Normal,
                ),
                PlanarGroupRow::static_kv(
                    "独立 config.toml 覆盖",
                    if store.provider_model.project_override_enabled {
                        "已启用"
                    } else {
                        "跟随全局"
                    },
                    DotSemantic::Normal,
                ),
            ];
            out.push_str(&render_planar_group_box(&rows));
            for snap in store.sse_store.tasks().values() {
                out.push_str(&render_task_action_card(snap));
            }
        }
        "bugs" => {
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
                empty_ok_message: "当前项目无待修高优缺陷",
                primary_submit_label: "批量派发给空闲 Worker 自动修复",
                secondary_reject_label: None,
                top_n_shortcut_label: Some("按 P0→P3 选中前 5 项待派发"),
            };
            out.push_str(&render_batch_triage_list(&cfg, &store.bug_selection, &rows));
        }
        "tickets" => {
            let rows = vec![
                PlanarGroupRow::static_kv(
                    "TKT-204 · UI V2 纯 Rust 芯片化迁移",
                    "ReviewReceipt 已签发",
                    DotSemantic::Normal,
                ),
                PlanarGroupRow::static_kv(
                    "独立门禁凭证",
                    "rcpt-task-reviewer-gate · 0 蓝色微点通过",
                    DotSemantic::Normal,
                ),
            ];
            out.push_str(&render_planar_group_box(&rows));
            if let Some(rev) = store.sse_store.get_task("task-reviewer-gate") {
                out.push_str(&render_task_action_card(rev));
            }
        }
        "members" => {
            let rows = vec![
                PlanarGroupRow::static_kv("Explicit 交互主 Agent", "在线 · gpt-5.3-codex", DotSemantic::Normal),
                PlanarGroupRow::static_kv("SubWorker 执行编队", "1 运行中 · 隔离工作树", DotSemantic::Normal),
                PlanarGroupRow::static_kv("Reviewer 独立验收官", "1 待人工确认关闭", DotSemantic::Abnormal),
                PlanarGroupRow::static_kv("Auditor 深度审计官", "强隔离独立模型槽位", DotSemantic::Normal),
            ];
            out.push_str(&render_planar_group_box(&rows));
        }
        "patrol" => {
            let rows = vec![
                PlanarGroupRow::static_kv("周期自进化巡检 (7200s)", "运行正常 · 无僵尸租约", DotSemantic::Normal),
                PlanarGroupRow::static_kv("Playbook 自动止血守卫", "连续失败 2 次自动挂起告警", DotSemantic::Normal),
                PlanarGroupRow::static_kv("最近一次巡检结论", "全仓门禁与契约表零漂移", DotSemantic::Normal),
            ];
            out.push_str(&render_planar_group_box(&rows));
        }
        "browser" => {
            out.push_str(&format!(
                r#"<div class="group-box" style="padding:14px;"><div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;"><span style="font-weight:600;color:#ffffff;">nn-browser 纯视口实时帧采样</span>{}</div><div style="padding:18px;border-radius:10px;background:#0d0d0d;border:1px solid rgba(255,255,255,0.08);font-size:12.5px;color:#a0a0a0;text-align:center;">当前无验证码/登录阻断 · Agent 后台静默采集中</div><div style="margin-top:10px;display:flex;justify-content:flex-end;"><button type="button" class="mini-pill-action" data-ui-act="takeover-browser" style="background:#ffffff;color:#000000;font-weight:650;">{}<span>人工接管画面</span></button></div></div>"#,
                render_dot_label(DotSemantic::Normal, "视口就绪", true),
                render_icon_svg(IconId::PanelBrowser, 14, DotSemantic::None)
            ));
        }
        "inbox" => {
            let rows = vec![
                PlanarGroupRow::static_kv("CEO 全局寻址键", "global:ceo", DotSemantic::Normal),
                PlanarGroupRow::static_kv(
                    "当前项目主会话键",
                    format!("{}:explicit", store.active_project_id),
                    DotSemantic::Normal,
                ),
                PlanarGroupRow::static_kv(
                    "免审批安全目录白名单",
                    "/Volumes/extension/worktrees/humanagent",
                    DotSemantic::Normal,
                ),
            ];
            out.push_str(&render_planar_group_box(&rows));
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
                    right_badge: Some("Reviewer 通过".into()),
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
        }
        "stats" => {
            let table = render_hairline_table(
                Some("跨机节点算力与额度实时监控"),
                &[
                    "主机节点".into(),
                    "角色".into(),
                    "CPU / 内存".into(),
                    "状态".into(),
                ],
                &[
                    vec![
                        "Mac Studio M3 Ultra".into(),
                        "active_ceo".into(),
                        "14% · 42 / 192 GB".into(),
                        "正常".into(),
                    ],
                    vec![
                        "Acer Swift Windows".into(),
                        "local_president".into(),
                        "9% · 11 / 32 GB".into(),
                        "正常".into(),
                    ],
                ],
                Some(3),
            );
            out.push_str(&table);
            let pwr_rows = vec![PlanarGroupRow {
                leading_icon: Some((IconId::PanelStats, DotSemantic::Normal)),
                title: "低功耗静默节流模式（保留心跳 · 暂停后台巡检）".into(),
                subtitle: Some("适合笔记本电池供电或夜间待机".into()),
                trailing_text: Some(
                    if store.remote_flags.low_power_mode {
                        "已开启"
                    } else {
                        "未开启 · 切换"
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
            }];
            out.push_str(&render_planar_group_box(&pwr_rows));
        }
        _ => {}
    }

    out.push_str("</div>");
    out
}

fn render_media_preview(store: &UiV2AppStore) -> String {
    let target = if store.preview_target.is_empty() {
        "/Volumes/extension/out/preview.png"
    } else {
        store.preview_target.as_str()
    };
    let raw_url = build_raw_media_url(&store.conn.active_url, target);
    format!(
        r#"<div class="group-box" style="padding:14px;"><div style="font-size:12.5px;color:#d6d6d6;margin-bottom:8px;">原图免路径直览</div><img src="{}" alt="预览图像" style="width:100%;border-radius:10px;background:#0a0a0a;" /></div>"#,
        escape_html(&raw_url)
    )
}

fn render_html_preview(store: &UiV2AppStore) -> String {
    let target = if store.preview_target.is_empty() {
        "docs/ui-v2/prototype.html"
    } else {
        store.preview_target.as_str()
    };
    format!(
        r#"<div class="group-box" style="padding:14px;"><div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;"><strong style="color:#ffffff;">HTML 隔离沙箱预览</strong><button type="button" class="chip-btn" data-open-ext-url="{}">系统浏览器打开 ↗</button></div><div style="font-size:12px;color:#a0a0a0;">已挂载安全沙箱资源：<code>{}</code></div></div>"#,
        escape_html(target),
        escape_html(target)
    )
}

fn render_changes_diff_drawer() -> String {
    let mut out = String::new();
    out.push_str(
        r#"<div class="settings-sec-label"><span>本次变更集 Unified Diff（绿增 / 红删微点）</span><span>crates/ha-ui</span></div>"#,
    );
    out.push_str(&render_unified_diff_card(
        "crates/ha-ui/src/chips/app_shell_chip.rs",
        "+218 / -0",
        "@@ -0,0 +1,4 @@\n-legacy_handwritten_js_router();\n+pub fn render_app_shell_chip(store: &UiV2AppStore) -> Result<String, String>",
    ));
    out
}

fn step_panels_kind(store: &UiV2AppStore, _req: ()) -> Result<DrawerKind, String> {
    Ok(project_panels_kind(store)?.kind)
}

fn step_panels_html(store: &UiV2AppStore, kind: DrawerKind) -> Result<String, String> {
    emit_panels_html(PanelsDrawerInput { store, kind })
}

/// Netlist-registered `UiV2ProjectGlobalPanelsCircuit` (`StaticChain::bind_chips`).
#[appsdk_chip_compiler::compile_chips(typed)]
pub fn ui_v2_project_global_panels_circuit() -> impl CompositeChip<UiV2AppStore, (), String> {
    StaticChain::bind_chips(
        "UiV2ProjectGlobalPanelsCircuit",
        "panels_drawer_req",
        "panels_drawer_html",
        [
            Chip::new(
                "C6ResolvePanelsDrawerKind",
                "panels_drawer_req",
                "resolved_panels_drawer_kind",
                Effect::Pure,
                step_panels_kind,
            ),
            Chip::new(
                "C6EmitPanelsHtml",
                "resolved_panels_drawer_kind",
                "panels_drawer_html",
                Effect::Pure,
                step_panels_html,
            ),
        ],
    )
}

/// Renders `C6 ProjectGlobalPanelsChip` via `UiV2ProjectGlobalPanelsCircuit`.
pub fn render_project_global_panels_chip(store: &UiV2AppStore) -> Result<String, String> {
    ui_v2_project_global_panels_circuit().run(store, ())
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
        assert!(bento.contains("Design 协同群聊"));

        for tab in [
            "board", "graph", "design", "overview", "bugs", "tickets", "members", "patrol",
            "browser", "inbox", "memory", "stats",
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
