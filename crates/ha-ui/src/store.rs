//! Unified Single-Source State & Action Reducer (`UiV2AppStore`) for HumanAgent UI V2.
//!
//! Coordinates all Tier-0 Shared Base Operators (`O01`..`O12`) so all 7 Tier-2 Composite Surface
//! Chips (`C1`..`C7`) render deterministically from one typed state snapshot without ad-hoc global
//! mutable JS variables or divergent panel states.

use crate::icons::DotSemantic;
use crate::micro_chips::{
    DiscoveredHostNode, PresentItem, ProviderModelViewState, ToolTraceItem,
};
use crate::ops::{
    severity_priority_rank, BatchSelection, ClientConnectionState, DomPatch, DrawerKind,
    DrawerSheetState, FoldSet, PrimaryScene, PrioritizedCandidate, RemoteAuthIssueKind,
    RouteTarget, ScrollAnchorDecision, ScrollAnchorState, ScrollViewportMetrics, SettingsLayer,
    SignalArena, SseDeltaStore, SseMergeOutcome, resolve_ui_v2_route,
};
use ha_types::{ReviewReceipt, SubagentRole, TaskCategory, TaskSnapshot, TaskStatus};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceProjectEntry {
    pub id: String,
    pub name: String,
    pub workspace_group: String,
    pub host_id: String,
    pub cwd: String,
    pub pinned: bool,
    pub running_count: u32,
    pub alert_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskUserCard {
    pub question: String,
    pub options: Vec<String>,
    pub resolved_choice: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationTurnEntry {
    pub turn_id: String,
    pub user_prompt: String,
    pub tool_traces: Vec<ToolTraceItem>,
    pub assistant_markdown: String,
    pub deliverables: Vec<PresentItem>,
    pub pending_ask: Option<AskUserCard>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetTaskRef {
    pub mode: String,
    pub task_id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalInboxItem {
    pub id: String,
    pub ticket_id: String,
    pub project_id: String,
    pub kind_tag: String,
    pub title: String,
    pub reviewer_hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointNodeEntry {
    pub ckpt_id: String,
    pub layer_label: String,
    pub summary: String,
    pub detail: String,
    pub abandoned_branch: bool,
    pub lesson_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BugLedgerItem {
    pub id: String,
    pub severity: String,
    pub title: String,
    pub source_note: String,
    pub dispatched: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryReviewItem {
    pub id: String,
    pub scope_tag: String,
    pub title: String,
    pub reviewer_verdict: String,
    pub dot: DotSemantic,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteServerFlags {
    pub global_paused: bool,
    pub qq_gateway_on: bool,
    pub sandbox_fence_on: bool,
    pub low_power_mode: bool,
    pub active_daemon_version: String,
    pub ota_staged_version: Option<String>,
    pub lkg_backup_version: String,
    pub status_notice: Option<String>,
}

impl Default for RemoteServerFlags {
    fn default() -> Self {
        Self {
            global_paused: false,
            qq_gateway_on: true,
            sandbox_fence_on: true,
            low_power_mode: false,
            active_daemon_version: "v0.2.0-rust".to_string(),
            ota_staged_version: Some("v0.2.1-wasm-ready".to_string()),
            lkg_backup_version: "v0.1.9-lkg".to_string(),
            status_notice: None,
        }
    }
}

/// Declarative action protocol dispatched by DOM events, native bridge callbacks, or WASM tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiV2Action {
    Boot {
        viewport_width_px: u32,
    },
    Resize {
        viewport_width_px: u32,
    },
    Route {
        action_key: String,
    },
    SelectProject {
        project_id: String,
    },
    OpenPanel {
        panel_tab: String,
    },
    DrillTask {
        task_id: String,
    },
    OpenPreview {
        kind: DrawerKind,
        target: String,
    },
    CloseOverlays,
    ToggleDrawerFullscreen,
    ToggleFold {
        fold_key: String,
    },
    ToggleTriageItem {
        domain: String,
        item_id: String,
    },
    SelectTop5Bugs,
    SubmitTriage {
        domain: String,
        approve: bool,
    },
    SetSettingsLayer {
        layer: SettingsLayer,
    },
    SetServerSettingsTab {
        tab: String,
    },
    PickEndpoint {
        raw_endpoint: String,
    },
    SelectHost {
        host_id: String,
    },
    ToggleTokenVisibility,
    SaveAndProbeEndpoint {
        raw_url: String,
        bearer_token: String,
    },
    SwitchAccount,
    CycleProvider,
    CycleModel,
    ToggleProjectOverride,
    ToggleTurbo,
    ComposerInput {
        text: String,
    },
    ExecuteSlash {
        command: String,
    },
    SetTargetTaskRef {
        mode: String,
        task_id: String,
        title: String,
    },
    ClearTargetTaskRef,
    SubmitPrompt {
        text: String,
    },
    MergeSteerQueue,
    ResolveAskUser {
        turn_id: String,
        chosen_option: String,
    },
    TaskOp {
        task_id: String,
        op: String,
    },
    ToggleGlobalPause,
    ToggleRemoteFlag {
        flag: String,
    },
    ToggleVoice,
    UserScroll {
        scroll_top: i32,
        client_height: i32,
        scroll_height: i32,
    },
    JumpToBottom,
}

impl UiV2Action {
    /// Decodes a `UiV2Action` from wire JSON without pulling in 31 internally-tagged serde `Content` visitors.
    pub fn from_json_value(v: &serde_json::Value) -> Result<Self, String> {
        let act = v
            .get("act")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "missing `act` string".to_string())?;
        let str_field = |k: &str| -> String {
            v.get(k)
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let u32_field = |k: &str, def: u32| -> u32 {
            v.get(k)
                .and_then(serde_json::Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(def)
        };
        let i32_field = |k: &str| -> i32 {
            v.get(k)
                .and_then(serde_json::Value::as_i64)
                .and_then(|n| i32::try_from(n).ok())
                .unwrap_or(0)
        };
        match act {
            "boot" => Ok(Self::Boot {
                viewport_width_px: u32_field("viewport_width_px", 392),
            }),
            "resize" => Ok(Self::Resize {
                viewport_width_px: u32_field("viewport_width_px", 392),
            }),
            "route" => Ok(Self::Route {
                action_key: str_field("action_key"),
            }),
            "select_project" => Ok(Self::SelectProject {
                project_id: str_field("project_id"),
            }),
            "open_panel" => Ok(Self::OpenPanel {
                panel_tab: str_field("panel_tab"),
            }),
            "drill_task" => Ok(Self::DrillTask {
                task_id: str_field("task_id"),
            }),
            "open_preview" => {
                let kind = match str_field("kind").as_str() {
                    "media_preview" => DrawerKind::MediaPreview,
                    "html_preview" => DrawerKind::HtmlPreview,
                    _ => DrawerKind::ChangesDiff,
                };
                Ok(Self::OpenPreview {
                    kind,
                    target: str_field("target"),
                })
            }
            "close_overlays" => Ok(Self::CloseOverlays),
            "toggle_drawer_fullscreen" => Ok(Self::ToggleDrawerFullscreen),
            "toggle_fold" => Ok(Self::ToggleFold {
                fold_key: str_field("fold_key"),
            }),
            "toggle_triage_item" => Ok(Self::ToggleTriageItem {
                domain: str_field("domain"),
                item_id: str_field("item_id"),
            }),
            "select_top5_bugs" => Ok(Self::SelectTop5Bugs),
            "submit_triage" => Ok(Self::SubmitTriage {
                domain: str_field("domain"),
                approve: v
                    .get("approve")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(true),
            }),
            "set_settings_layer" => {
                let layer = if str_field("layer") == "remote_server_and_providers" {
                    SettingsLayer::RemoteServerAndProviders
                } else {
                    SettingsLayer::ClientConnectionAndAccount
                };
                Ok(Self::SetSettingsLayer { layer })
            }
            "set_server_settings_tab" => Ok(Self::SetServerSettingsTab {
                tab: str_field("tab"),
            }),
            "pick_endpoint" => Ok(Self::PickEndpoint {
                raw_endpoint: str_field("raw_endpoint"),
            }),
            "select_host" => Ok(Self::SelectHost {
                host_id: str_field("host_id"),
            }),
            "toggle_token_visibility" => Ok(Self::ToggleTokenVisibility),
            "save_and_probe_endpoint" => Ok(Self::SaveAndProbeEndpoint {
                raw_url: str_field("raw_url"),
                bearer_token: str_field("bearer_token"),
            }),
            "switch_account" => Ok(Self::SwitchAccount),
            "cycle_provider" => Ok(Self::CycleProvider),
            "cycle_model" => Ok(Self::CycleModel),
            "toggle_project_override" => Ok(Self::ToggleProjectOverride),
            "toggle_turbo" => Ok(Self::ToggleTurbo),
            "composer_input" => Ok(Self::ComposerInput {
                text: str_field("text"),
            }),
            "execute_slash" => Ok(Self::ExecuteSlash {
                command: str_field("command"),
            }),
            "set_target_task_ref" => Ok(Self::SetTargetTaskRef {
                mode: str_field("mode"),
                task_id: str_field("task_id"),
                title: str_field("title"),
            }),
            "clear_target_task_ref" => Ok(Self::ClearTargetTaskRef),
            "submit_prompt" => Ok(Self::SubmitPrompt {
                text: str_field("text"),
            }),
            "merge_steer_queue" => Ok(Self::MergeSteerQueue),
            "resolve_ask_user" => Ok(Self::ResolveAskUser {
                turn_id: str_field("turn_id"),
                chosen_option: str_field("chosen_option"),
            }),
            "task_op" => Ok(Self::TaskOp {
                task_id: str_field("task_id"),
                op: str_field("op"),
            }),
            "toggle_global_pause" => Ok(Self::ToggleGlobalPause),
            "toggle_remote_flag" => Ok(Self::ToggleRemoteFlag {
                flag: str_field("flag"),
            }),
            "toggle_voice" => Ok(Self::ToggleVoice),
            "user_scroll" => Ok(Self::UserScroll {
                scroll_top: i32_field("scroll_top"),
                client_height: i32_field("client_height"),
                scroll_height: i32_field("scroll_height"),
            }),
            "jump_to_bottom" => Ok(Self::JumpToBottom),
            other => Err(format!("未知 UI V2 动作 `{other}`")),
        }
    }
}

pub struct UiV2AppStore {
    pub scene: PrimaryScene,
    pub drawer: DrawerSheetState,
    pub active_project_id: String,
    pub active_drill_task_id: Option<String>,
    pub preview_target: String,
    pub signals: SignalArena,
    pub sse_store: SseDeltaStore,
    pub conn: ClientConnectionState,
    pub auth_issue: Option<RemoteAuthIssueKind>,
    pub folds: FoldSet,
    pub approval_selection: BatchSelection,
    pub bug_selection: BatchSelection,
    pub memory_selection: BatchSelection,
    pub scroll_anchor: ScrollAnchorState,
    pub hosts: Vec<DiscoveredHostNode>,
    pub projects: Vec<WorkspaceProjectEntry>,
    pub provider_model: ProviderModelViewState,
    pub ceo_turns: Vec<ConversationTurnEntry>,
    pub project_turns: BTreeMap<String, Vec<ConversationTurnEntry>>,
    pub queued_prompts: Vec<String>,
    pub target_task_ref: Option<TargetTaskRef>,
    pub composer_draft: String,
    pub slash_menu_open: bool,
    pub voice_listening: bool,
    pub approval_items: Vec<ApprovalInboxItem>,
    pub checkpoints: Vec<CheckpointNodeEntry>,
    pub bugs: Vec<BugLedgerItem>,
    pub memory_candidates: Vec<MemoryReviewItem>,
    pub remote_flags: RemoteServerFlags,
}

impl Default for UiV2AppStore {
    fn default() -> Self {
        Self::new(392)
    }
}

impl UiV2AppStore {
    pub fn new(viewport_width_px: u32) -> Self {
        let mut conn = ClientConnectionState::default();
        if let Ok(profile) = conn.set_endpoint("100.88.14.22:10086") {
            conn.profile = profile;
        }
        conn.account_handle = "fanzhang".to_string();
        conn.connected_host_id = "mac-studio".to_string();
        conn.bearer_token = "ha_live_9f2a7c04e8b1c810".to_string();
        conn.last_probe_ok = Some(true);
        conn.last_probe_latency_ms = Some(18);

        let hosts = vec![
            DiscoveredHostNode {
                host_id: "mac-studio".to_string(),
                display_name: "Mac Studio M3 Ultra".to_string(),
                lease_role_label: "主控 active_ceo".to_string(),
                tailscale_host: "100.88.14.22".to_string(),
                lan_host: "192.168.31.18".to_string(),
                online: true,
            },
            DiscoveredHostNode {
                host_id: "win-acer".to_string(),
                display_name: "Acer Swift Windows".to_string(),
                lease_role_label: "节点 local_president".to_string(),
                tailscale_host: "100.88.14.39".to_string(),
                lan_host: "192.168.31.46".to_string(),
                online: true,
            },
        ];

        let projects = vec![
            WorkspaceProjectEntry {
                id: "humanagent".to_string(),
                name: "HumanAgent".to_string(),
                workspace_group: "核心底座".to_string(),
                host_id: "mac-studio".to_string(),
                cwd: "/Volumes/extension/code/humanagent".to_string(),
                pinned: true,
                running_count: 2,
                alert_count: 1,
            },
            WorkspaceProjectEntry {
                id: "routecodex".to_string(),
                name: "RouteCodex V3".to_string(),
                workspace_group: "核心底座".to_string(),
                host_id: "mac-studio".to_string(),
                cwd: "/Volumes/extension/code/routecodex".to_string(),
                pinned: true,
                running_count: 1,
                alert_count: 0,
            },
            WorkspaceProjectEntry {
                id: "zterm".to_string(),
                name: "ZTerm 跨机终端".to_string(),
                workspace_group: "多端客户端".to_string(),
                host_id: "win-acer".to_string(),
                cwd: "/Volumes/extension/code/zterm".to_string(),
                pinned: false,
                running_count: 1,
                alert_count: 0,
            },
        ];

        let mut sse_store = SseDeltaStore::new();
        for (seq, snap) in seed_default_tasks() {
            let outcome = sse_store.upsert_task_snapshot(Some(seq), snap);
            debug_assert_eq!(outcome, SseMergeOutcome::Applied);
        }

        let ceo_turns = vec![ConversationTurnEntry {
            turn_id: "ceo-turn-1".to_string(),
            user_prompt: "汇报跨机所有项目进度，并把待我拍板的事项整理出来".to_string(),
            tool_traces: vec![
                ToolTraceItem {
                    tool_name: "board.list".to_string(),
                    target_summary: "2 台在线主机 · 3 个活跃项目".to_string(),
                    dot: DotSemantic::Normal,
                    status_text: "正常".to_string(),
                },
                ToolTraceItem {
                    tool_name: "review.verify".to_string(),
                    target_summary: "TKT-204 ReviewReceipt 校验".to_string(),
                    dot: DotSemantic::Normal,
                    status_text: "通过".to_string(),
                },
                ToolTraceItem {
                    tool_name: "permission.request".to_string(),
                    target_summary: "UI V2 单二进制资源切换".to_string(),
                    dot: DotSemantic::Abnormal,
                    status_text: "待批".to_string(),
                },
            ],
            assistant_markdown: "跨机主控 **Mac Studio** 与节点 **Acer Windows** 均在线正常：\n- `HumanAgent`：Tier 0 算子与共享小芯片单测全绿，1 项发布门禁待您在右上角 **CEO** 胶囊一次性勾选放行。\n- `RouteCodex V3` & `ZTerm`：后台巡检无异常阻塞。".to_string(),
            deliverables: vec![PresentItem::Table {
                caption: Some("跨机项目实时脉冲".to_string()),
                headers: vec![
                    "项目".to_string(),
                    "驻留主机".to_string(),
                    "门禁状态".to_string(),
                ],
                rows: vec![
                    vec![
                        "HumanAgent".to_string(),
                        "Mac Studio".to_string(),
                        "算子/小芯片全绿".to_string(),
                    ],
                    vec![
                        "RouteCodex V3".to_string(),
                        "Mac Studio".to_string(),
                        "运行正常".to_string(),
                    ],
                    vec![
                        "ZTerm".to_string(),
                        "Acer Windows".to_string(),
                        "跨机直连正常".to_string(),
                    ],
                ],
                status_col_idx: Some(2),
            }],
            pending_ask: None,
        }];

        let mut project_turns = BTreeMap::new();
        project_turns.insert(
            "humanagent".to_string(),
            vec![ConversationTurnEntry {
                turn_id: "ha-turn-18".to_string(),
                user_prompt: "把 UI V2 共享小芯片组装成 7 个业务大芯片，并把交付结果发出来".to_string(),
                tool_traces: vec![
                    ToolTraceItem {
                        tool_name: "code.search".to_string(),
                        target_summary: "crates/ha-ui/src/*".to_string(),
                        dot: DotSemantic::Normal,
                        status_text: "正常".to_string(),
                    },
                    ToolTraceItem {
                        tool_name: "edit_file".to_string(),
                        target_summary: "7 composite surface chips".to_string(),
                        dot: DotSemantic::Normal,
                        status_text: "正常".to_string(),
                    },
                    ToolTraceItem {
                        tool_name: "exec_command".to_string(),
                        target_summary: "cargo test & clippy -D warnings".to_string(),
                        dot: DotSemantic::Normal,
                        status_text: "0 警告".to_string(),
                    },
                    ToolTraceItem {
                        tool_name: "user.present".to_string(),
                        target_summary: "架构文档 + 变更集 Diff".to_string(),
                        dot: DotSemantic::Normal,
                        status_text: "已交付".to_string(),
                    },
                ],
                assistant_markdown: "已完成 **Tier 1 共享小芯片 (`MC01`~`MC10`)** 与 **Tier 2 业务大芯片 (`C1`~`C7`)** 拼装，零手写业务 JS、零蓝色微点，WASM 体积保持在 `< 350 KB` 预算内。".to_string(),
                deliverables: vec![
                    PresentItem::MarkdownFile {
                        path: "/Volumes/extension/code/humanagent/docs/ui-v2/README.md".to_string(),
                        label: Some("UI V2 三层芯片化规范 (README.md)".to_string()),
                    },
                    PresentItem::HtmlFile {
                        path: "/Volumes/extension/code/humanagent/docs/ui-v2/prototype.html".to_string(),
                        label: Some("纯黑白灰矢量交互原型 (prototype.html)".to_string()),
                    },
                    PresentItem::ChangesDiff {
                        file_count: 21,
                        net_delta_label: "+4,120 / -0 (纯 Rust crates/ha-ui)".to_string(),
                    },
                ],
                pending_ask: Some(AskUserCard {
                    question: "Wave UI-4 切换默认根路由 `/` 时，是否同时将离线首屏 WASM 包同步到 iOS / Android / 鸿蒙三端资源目录？".to_string(),
                    options: vec![
                        "同步四端离线首屏包并切主路由".to_string(),
                        "先切 Web/macOS 主路由，移动端分步同步".to_string(),
                    ],
                    resolved_choice: None,
                }),
            }],
        );

        let approval_items = vec![
            ApprovalInboxItem {
                id: "ap-204-1".to_string(),
                ticket_id: "TKT-204".to_string(),
                project_id: "humanagent".to_string(),
                kind_tag: "[越界写审批]".to_string(),
                title: "允许 Worker 写入 clients/shared-bridge 离线引导资源".to_string(),
                reviewer_hint: "Reviewer 独立核验无宿主污染".to_string(),
            },
            ApprovalInboxItem {
                id: "ap-204-2".to_string(),
                ticket_id: "TKT-204".to_string(),
                project_id: "humanagent".to_string(),
                kind_tag: "[发布门禁]".to_string(),
                title: "预备 UI V2 单二进制静态包 stage 至待生效队列".to_string(),
                reviewer_hint: "无暴力重启 · 空闲自动切换".to_string(),
            },
        ];
        let mut approval_selection = BatchSelection::new();
        approval_selection.toggle("ap-204-1");
        approval_selection.toggle("ap-204-2");

        let checkpoints = vec![
            CheckpointNodeEntry {
                ckpt_id: "ckpt-L3-current".to_string(),
                layer_label: "L3 · 当前提交存档 (Turn #18)".to_string(),
                summary: "完成 MC01-MC10 与 C1-C7 纯 Rust 声明式组装，WASM < 350KB".to_string(),
                detail: "所有状态微点严格收敛为 #22c55e 绿常 / #ef4444 红异，0 蓝色点。".to_string(),
                abandoned_branch: false,
                lesson_note: None,
            },
            CheckpointNodeEntry {
                ckpt_id: "ckpt-L2-abandoned".to_string(),
                layer_label: "L2 · 已废弃分支 (Turn #11 · 失败教训留存)".to_string(),
                summary: "尝试在构建期修改冻结 CHIP_REGISTRY 引发门禁阻断".to_string(),
                detail: "已提炼教训：并行构建期走 ha-ui 内部 UiCircuit2/UiCircuit3 强类型管线，待 Wave UI-4 删旧 JS 时一次性原子换绑。".to_string(),
                abandoned_branch: true,
                lesson_note: Some("避免无 Red->Bug->Green 收据触碰冻结注册表".to_string()),
            },
            CheckpointNodeEntry {
                ckpt_id: "ckpt-L1-base".to_string(),
                layer_label: "L1 · 基线里程碑 (Wave UI-1 · PR #22)".to_string(),
                summary: "冻结 O01-O12 共享基础算子与 42 枚白灰平面矢量图标".to_string(),
                detail: "1:1 绑定 ha_config::TOOL_DISPLAY_TABLE，20/20 单测通过。".to_string(),
                abandoned_branch: false,
                lesson_note: None,
            },
        ];

        let bugs = vec![
            BugLedgerItem {
                id: "BUG-101".to_string(),
                severity: "P0".to_string(),
                title: "旧版 JS 整树 innerHTML 刷新导致手机端九宫格输入法丢焦点".to_string(),
                source_note: "Auditor 巡检 · 由 O01 DomPatch 根治".to_string(),
                dispatched: false,
            },
            BugLedgerItem {
                id: "BUG-102".to_string(),
                severity: "P1".to_string(),
                title: "四端离线配网界面重复手写 URL 补端口规则且偶发不一致".to_string(),
                source_note: "Auditor 巡检 · 由 MC10 EndpointAccountChip 统一".to_string(),
                dispatched: false,
            },
            BugLedgerItem {
                id: "BUG-103".to_string(),
                severity: "P2".to_string(),
                title: "Task 卡片动作条在流内、Board 与 Tickets 三处存在状态漂移".to_string(),
                source_note: "Reviewer 复盘 · 由 MC07 TaskActionStripChip 收敛".to_string(),
                dispatched: false,
            },
        ];

        let memory_candidates = vec![
            MemoryReviewItem {
                id: "mem-01".to_string(),
                scope_tag: "[全局视觉约束]".to_string(),
                title: "全界面纯黑白灰无彩主调，仅用 6px 绿点表示正常、红点表示异常，禁用蓝色点".to_string(),
                reviewer_verdict: "Reviewer 核验通过 · 建议晋升长期记忆".to_string(),
                dot: DotSemantic::Normal,
            },
            MemoryReviewItem {
                id: "mem-02".to_string(),
                scope_tag: "[跨端宿主协议]".to_string(),
                title: "macOS/iOS/Android/鸿蒙统一复用 PROTOCOL_V1 WebView Host + 离线 WASM 首屏包".to_string(),
                reviewer_verdict: "Reviewer 核验通过 · 架构一致性高".to_string(),
                dot: DotSemantic::Normal,
            },
        ];
        let mut memory_selection = BatchSelection::new();
        memory_selection.toggle("mem-01");

        Self {
            scene: PrimaryScene::CeoOriginHome,
            drawer: DrawerSheetState::new(viewport_width_px),
            active_project_id: "humanagent".to_string(),
            active_drill_task_id: None,
            preview_target: String::new(),
            signals: SignalArena::new(),
            sse_store,
            conn,
            auth_issue: None,
            folds: FoldSet::new(),
            approval_selection,
            bug_selection: BatchSelection::new(),
            memory_selection,
            scroll_anchor: ScrollAnchorState::default(),
            hosts,
            projects,
            provider_model: ProviderModelViewState::default(),
            ceo_turns,
            project_turns,
            queued_prompts: vec!["顺便验证 release-tiny 下 ha_ui.wasm 体积小于 350KB".to_string()],
            target_task_ref: None,
            composer_draft: String::new(),
            slash_menu_open: false,
            voice_listening: false,
            approval_items,
            checkpoints,
            bugs,
            memory_candidates,
            remote_flags: RemoteServerFlags::default(),
        }
    }

    pub fn active_project(&self) -> Option<&WorkspaceProjectEntry> {
        self.projects.iter().find(|p| p.id == self.active_project_id)
    }

    /// Computes the overall CEO pulse semantic dot (`Abnormal` if global paused or pending approvals exist).
    pub fn ceo_pulse_dot(&self) -> DotSemantic {
        if self.remote_flags.global_paused || !self.approval_items.is_empty() {
            DotSemantic::Abnormal
        } else {
            DotSemantic::Normal
        }
    }

    pub fn pending_approval_count(&self) -> usize {
        self.approval_items.len()
    }

    pub fn all_tasks(&self) -> Vec<&TaskSnapshot> {
        self.sse_store.tasks().values().collect()
    }

    /// Applies a typed `UiV2Action` and returns targeted `DomPatch` hints for incremental host updates.
    pub fn apply_action(&mut self, action: UiV2Action) -> Result<Vec<DomPatch>, String> {
        let mut patches = Vec::new();
        match action {
            UiV2Action::Boot { viewport_width_px } => {
                *self = Self::new(viewport_width_px);
            }
            UiV2Action::Resize { viewport_width_px } => {
                self.drawer.viewport_width_px = viewport_width_px;
            }
            UiV2Action::Route { action_key } => {
                let row = resolve_ui_v2_route(&action_key)
                    .ok_or_else(|| format!("未注册的 UI V2 路由动作: `{action_key}`"))?;
                match row.target {
                    RouteTarget::Scene(sc) => {
                        self.scene = sc;
                        if sc != PrimaryScene::ImplicitReadonlyDrill {
                            self.active_drill_task_id = None;
                        }
                        if self.drawer.viewport_width_px < crate::ops::DESKTOP_DOCK_BREAKPOINT_PX {
                            self.drawer.close_overlays();
                        }
                    }
                    RouteTarget::LeftSpaceIndex => {
                        self.drawer.toggle_left_space_sheet();
                    }
                    RouteTarget::Drawer { kind, panel_tab } => {
                        if !panel_tab.is_empty() {
                            self.drawer.active_panel_tab = panel_tab.to_string();
                        }
                        self.drawer.open_drawer(kind, false);
                    }
                    RouteTarget::Settings(layer) => {
                        self.drawer.open_settings(layer);
                    }
                }
            }
            UiV2Action::SelectProject { project_id } => {
                if !self.projects.iter().any(|p| p.id == project_id) {
                    return Err(format!("未知项目 `{project_id}`"));
                }
                self.active_project_id = project_id;
                self.scene = PrimaryScene::ProjectExplicitSession;
                self.active_drill_task_id = None;
                let _decision = self.scroll_anchor.jump_to_bottom();
                if self.drawer.viewport_width_px < crate::ops::DESKTOP_DOCK_BREAKPOINT_PX {
                    self.drawer.close_overlays();
                }
            }
            UiV2Action::OpenPanel { panel_tab } => {
                self.drawer.active_panel_tab = panel_tab;
                self.drawer
                    .open_drawer(DrawerKind::ProjectOrGlobalPanel, false);
            }
            UiV2Action::DrillTask { task_id } => {
                self.active_drill_task_id = Some(task_id);
                self.scene = PrimaryScene::ImplicitReadonlyDrill;
                if self.drawer.viewport_width_px < crate::ops::DESKTOP_DOCK_BREAKPOINT_PX {
                    self.drawer.close_overlays();
                }
            }
            UiV2Action::OpenPreview { kind, target } => {
                self.preview_target = target;
                self.drawer.open_drawer(kind, false);
            }
            UiV2Action::CloseOverlays => {
                self.drawer.close_overlays();
                self.slash_menu_open = false;
            }
            UiV2Action::ToggleDrawerFullscreen => {
                self.drawer.drawer_fullscreen = !self.drawer.drawer_fullscreen;
            }
            UiV2Action::ToggleFold { fold_key } => {
                self.folds.toggle(&fold_key);
            }
            UiV2Action::ToggleTriageItem { domain, item_id } => match domain.as_str() {
                "approvals" => {
                    self.approval_selection.toggle(&item_id);
                }
                "bugs" => {
                    self.bug_selection.toggle(&item_id);
                }
                "memory" => {
                    self.memory_selection.toggle(&item_id);
                }
                _ => return Err(format!("未知批量勾选域 `{domain}`")),
            },
            UiV2Action::SelectTop5Bugs => {
                let candidates: Vec<PrioritizedCandidate> = self
                    .bugs
                    .iter()
                    .map(|b| PrioritizedCandidate {
                        id: b.id.clone(),
                        priority_rank: severity_priority_rank(&b.severity),
                        eligible: !b.dispatched,
                    })
                    .collect();
                self.bug_selection.select_top_n(&candidates, 5);
            }
            UiV2Action::SubmitTriage { domain, approve } => match domain.as_str() {
                "approvals" => {
                    let picked = self.approval_selection.selected_ids();
                    self.approval_items.retain(|it| !picked.contains(&it.id));
                    self.approval_selection.clear();
                    self.remote_flags.status_notice = Some(format!(
                        "已一次性{} {} 项审批",
                        if approve { "放行" } else { "驳回" },
                        picked.len()
                    ));
                }
                "bugs" => {
                    let picked = self.bug_selection.selected_ids();
                    for b in &mut self.bugs {
                        if picked.contains(&b.id) && approve {
                            b.dispatched = true;
                        }
                    }
                    self.bug_selection.clear();
                    self.remote_flags.status_notice =
                        Some(format!("已批量派发 {} 项高优缺陷给空闲 Worker", picked.len()));
                }
                "memory" => {
                    let picked = self.memory_selection.selected_ids();
                    self.memory_candidates.retain(|m| !picked.contains(&m.id));
                    self.memory_selection.clear();
                    self.remote_flags.status_notice = Some(format!(
                        "已{} {} 项全局记忆晋升",
                        if approve { "批准" } else { "驳回" },
                        picked.len()
                    ));
                }
                _ => return Err(format!("未知批量提交域 `{domain}`")),
            },
            UiV2Action::SetSettingsLayer { layer } => {
                self.drawer.open_settings(layer);
            }
            UiV2Action::SetServerSettingsTab { tab } => {
                self.drawer.settings_server_tab = tab;
                self.drawer
                    .open_settings(SettingsLayer::RemoteServerAndProviders);
            }
            UiV2Action::PickEndpoint { raw_endpoint } => {
                self.conn.set_endpoint(&raw_endpoint)?;
                self.conn.last_probe_ok = Some(true);
                self.conn.last_probe_latency_ms = Some(12);
                self.auth_issue = None;
            }
            UiV2Action::SelectHost { host_id } => {
                let Some(host) = self.hosts.iter().find(|h| h.host_id == host_id) else {
                    return Err(format!("未知主机节点 `{host_id}`"));
                };
                let target_ep = format!("{}:10086", host.tailscale_host);
                let online = host.online;
                self.conn.connected_host_id = host_id;
                self.conn.set_endpoint(&target_ep)?;
                self.conn.last_probe_ok = Some(online);
                self.conn.last_probe_latency_ms = if online { Some(16) } else { None };
            }
            UiV2Action::ToggleTokenVisibility => {
                self.conn.token_masked = !self.conn.token_masked;
            }
            UiV2Action::SaveAndProbeEndpoint {
                raw_url,
                bearer_token,
            } => {
                self.conn.set_endpoint(&raw_url)?;
                let clean_tok = bearer_token.trim();
                if !clean_tok.contains('•') {
                    self.conn.bearer_token = clean_tok.to_string();
                }
                if self.conn.bearer_token.trim().is_empty() {
                    self.conn.last_probe_ok = Some(false);
                    self.auth_issue = Some(RemoteAuthIssueKind::Http401Unauthorized);
                } else {
                    self.conn.last_probe_ok = Some(true);
                    self.conn.last_probe_latency_ms = Some(14);
                    self.auth_issue = None;
                }
            }
            UiV2Action::SwitchAccount => {
                self.conn.account_handle = if self.conn.account_handle == "fanzhang" {
                    "ops-studio".to_string()
                } else {
                    "fanzhang".to_string()
                };
            }
            UiV2Action::CycleProvider => {
                let next = match self.provider_model.active_provider.as_str() {
                    "Codex OAuth" => ("AGY Antigravity", "claude-opus-4-6", "MAX · 周剩 91%"),
                    "AGY Antigravity" => ("Pi Local oMLX", "qwen3-coder-next", "本地 M3 Ultra · 免配额"),
                    _ => ("Codex OAuth", "gpt-5.3-codex", "PLUS · 周剩 82%"),
                };
                self.provider_model.active_provider = next.0.to_string();
                self.provider_model.active_model = next.1.to_string();
                self.provider_model.quota_summary = next.2.to_string();
            }
            UiV2Action::CycleModel => {
                self.provider_model.active_model = match self.provider_model.active_model.as_str() {
                    "gpt-5.3-codex" => "gpt-5.4-pro".to_string(),
                    "gpt-5.4-pro" => "claude-opus-4-6".to_string(),
                    _ => "gpt-5.3-codex".to_string(),
                };
            }
            UiV2Action::ToggleProjectOverride => {
                self.provider_model.project_override_enabled =
                    !self.provider_model.project_override_enabled;
            }
            UiV2Action::ToggleTurbo => {
                self.provider_model.turbo_enabled = !self.provider_model.turbo_enabled;
            }
            UiV2Action::ComposerInput { text } => {
                self.slash_menu_open = text.trim_start().starts_with('/');
                self.composer_draft = text;
            }
            UiV2Action::ExecuteSlash { command } => {
                self.slash_menu_open = false;
                self.composer_draft.clear();
                match command.trim() {
                    "/compact" => {
                        self.provider_model.context_used_tokens = 14_200;
                        self.remote_flags.status_notice =
                            Some("已执行 /compact：历史轮次已无损压缩进 L3 Checkpoint".to_string());
                    }
                    "/new" => {
                        if self.scene == PrimaryScene::CeoOriginHome {
                            self.ceo_turns.clear();
                        } else {
                            self.project_turns.insert(self.active_project_id.clone(), Vec::new());
                        }
                    }
                    "/clear" => {
                        self.queued_prompts.clear();
                        self.target_task_ref = None;
                    }
                    other => return Err(format!("未知 Slash 指令 `{other}`")),
                }
                patches.push(DomPatch::SetInputValue {
                    selector: "#ha-composer-input".to_string(),
                    value: String::new(),
                });
            }
            UiV2Action::SetTargetTaskRef {
                mode,
                task_id,
                title,
            } => {
                self.target_task_ref = Some(TargetTaskRef {
                    mode,
                    task_id,
                    title,
                });
                if self.drawer.viewport_width_px < crate::ops::DESKTOP_DOCK_BREAKPOINT_PX {
                    self.drawer.close_overlays();
                }
            }
            UiV2Action::ClearTargetTaskRef => {
                self.target_task_ref = None;
            }
            UiV2Action::SubmitPrompt { text } => {
                let clean = text.trim();
                if clean.is_empty() {
                    return Ok(patches);
                }
                if clean.starts_with('/') {
                    return self.apply_action(UiV2Action::ExecuteSlash {
                        command: clean.to_string(),
                    });
                }
                let prompt_body = if let Some(tref) = self.target_task_ref.take() {
                    format!("[{} -> {}] {clean}", tref.mode, tref.title)
                } else {
                    clean.to_string()
                };
                let new_turn = ConversationTurnEntry {
                    turn_id: format!("turn-user-{}", self.ceo_turns.len() + 20),
                    user_prompt: prompt_body,
                    tool_traces: vec![ToolTraceItem {
                        tool_name: "session.send".to_string(),
                        target_summary: self.active_project_id.clone(),
                        dot: DotSemantic::Normal,
                        status_text: "已派发".to_string(),
                    }],
                    assistant_markdown: "已收到指令并通过强类型 `/api/op` 管道投递执行。".to_string(),
                    deliverables: Vec::new(),
                    pending_ask: None,
                };
                if self.scene == PrimaryScene::CeoOriginHome {
                    self.ceo_turns.push(new_turn);
                } else {
                    self.project_turns
                        .entry(self.active_project_id.clone())
                        .or_default()
                        .push(new_turn);
                }
                self.composer_draft.clear();
                self.slash_menu_open = false;
                let _decision = self.scroll_anchor.jump_to_bottom();
                patches.push(DomPatch::SetInputValue {
                    selector: "#ha-composer-input".to_string(),
                    value: String::new(),
                });
            }
            UiV2Action::MergeSteerQueue => {
                if !self.queued_prompts.is_empty() {
                    let merged = self.queued_prompts.join("；");
                    self.queued_prompts.clear();
                    return self.apply_action(UiV2Action::SubmitPrompt {
                        text: format!("合并追加指示：{merged}"),
                    });
                }
            }
            UiV2Action::ResolveAskUser {
                turn_id,
                chosen_option,
            } => {
                for turns in std::iter::once(&mut self.ceo_turns)
                    .chain(self.project_turns.values_mut())
                {
                    for turn in turns {
                        if turn.turn_id == turn_id {
                            if let Some(ask) = &mut turn.pending_ask {
                                ask.resolved_choice = Some(chosen_option.clone());
                            }
                        }
                    }
                }
            }
            UiV2Action::TaskOp { task_id, op } => {
                let next_status = match op.as_str() {
                    "accept_close" => TaskStatus::Succeeded,
                    "stop" => TaskStatus::Stopped,
                    _ => return Err(format!("未知任务动作 `{op}`")),
                };
                let _updated = self.sse_store.set_task_status_in_place(&task_id, next_status);
            }
            UiV2Action::ToggleGlobalPause => {
                self.remote_flags.global_paused = !self.remote_flags.global_paused;
            }
            UiV2Action::ToggleRemoteFlag { flag } => match flag.as_str() {
                "qq_gateway" => self.remote_flags.qq_gateway_on = !self.remote_flags.qq_gateway_on,
                "sandbox_fence" => {
                    self.remote_flags.sandbox_fence_on = !self.remote_flags.sandbox_fence_on;
                }
                "low_power" => self.remote_flags.low_power_mode = !self.remote_flags.low_power_mode,
                "apply_ota" => {
                    if let Some(staged) = self.remote_flags.ota_staged_version.take() {
                        self.remote_flags.lkg_backup_version =
                            self.remote_flags.active_daemon_version.clone();
                        self.remote_flags.active_daemon_version = staged;
                        self.remote_flags.status_notice =
                            Some("已预约空闲窗口无暴力热切换至新版本".to_string());
                    }
                }
                "rollback_lkg" => {
                    std::mem::swap(
                        &mut self.remote_flags.active_daemon_version,
                        &mut self.remote_flags.lkg_backup_version,
                    );
                    self.remote_flags.status_notice =
                        Some("已原子回滚至 LKG 双备份稳定版本".to_string());
                }
                _ => return Err(format!("未知远端开关 `{flag}`")),
            },
            UiV2Action::ToggleVoice => {
                self.voice_listening = !self.voice_listening;
            }
            UiV2Action::UserScroll {
                scroll_top,
                client_height,
                scroll_height,
            } => {
                let decision = self.scroll_anchor.on_user_scroll(ScrollViewportMetrics {
                    scroll_top,
                    client_height,
                    scroll_height,
                });
                let show_pill = matches!(
                    decision,
                    ScrollAnchorDecision::HoldReadingLock {
                        show_jump_pill: true
                    }
                );
                patches.push(DomPatch::ToggleClass {
                    selector: "#ha-scroll-jump-pill".to_string(),
                    class_name: "is-visible".to_string(),
                    enabled: show_pill,
                });
            }
            UiV2Action::JumpToBottom => {
                let _decision = self.scroll_anchor.jump_to_bottom();
                patches.push(DomPatch::ToggleClass {
                    selector: "#ha-scroll-jump-pill".to_string(),
                    class_name: "is-visible".to_string(),
                    enabled: false,
                });
            }
        }
        Ok(patches)
    }
}

fn build_seed_snapshot(
    task_id: &str,
    title: &str,
    role: SubagentRole,
    status: TaskStatus,
    turn_count: u64,
    with_receipt: bool,
) -> TaskSnapshot {
    let review_receipts = if with_receipt {
        vec![ReviewReceipt {
            receipt_id: format!("rcpt-{task_id}"),
            review_ticket_id: Some("TKT-204".to_string()),
            reviewer_task_id: task_id.to_string(),
            reviewed_task_id: Some("task-worker-chips".to_string()),
            reviewed_delivery_version: Some(1),
            reviewer_agent_key: "humanagent:sub:reviewer".to_string(),
            reviewer_provider: None,
            reviewer_model: None,
            verdict: "pass".to_string(),
            summary: "20/20 算子与小芯片单测全绿，0 蓝色微点".to_string(),
            report_path: None,
            issued_at: "2026-12-19T07:00:00Z".to_string(),
        }]
    } else {
        Vec::new()
    };
    TaskSnapshot {
        task_id: task_id.to_string(),
        title: title.to_string(),
        directive: title.to_string(),
        project_id: Some("humanagent".to_string()),
        parent_task_id: None,
        ticket_id: Some("TKT-204".to_string()),
        bug_ids: Vec::new(),
        canonical_dispatch_kind: None,
        delivery_outcome: None,
        delivery_version: 1,
        requires_manager_acceptance: false,
        accounted_delivery_sources: Vec::new(),
        consumed_delivery_ids: Vec::new(),
        creator_id: None,
        manager_id: None,
        leader_agent_key: None,
        current_owner: None,
        proxy_agent: None,
        owner_epoch: 1,
        stage: None,
        resume_checkpoint_id: None,
        participants: Vec::new(),
        progress_note: None,
        closed_by: None,
        closed_at: None,
        requires_creator_close: false,
        subagent_role: Some(role),
        task_kind: None,
        task_category: TaskCategory::Standard,
        dispatch_purpose: None,
        provider_id: None,
        model_override: None,
        depends_on: Vec::new(),
        dependency_requirements: BTreeMap::new(),
        accepted_delivery_event_id: None,
        accepted_delivery_version: None,
        manager_rejection_reason: None,
        write_scope: Vec::new(),
        images: Vec::new(),
        agent_key: None,
        workspace_cwd: None,
        status,
        output: String::new(),
        turn_count,
        retry_count: 0,
        created_at: "2026-12-19T06:30:00Z".to_string(),
        updated_at: "2026-12-19T07:00:00Z".to_string(),
        checkpoint: None,
        checkpoints: Vec::new(),
        active_checkpoint_id: None,
        branch_epoch: 0,
        parent_branch_epoch: None,
        memory_scanned_at: None,
        memory_audit_source_task_ids: Vec::new(),
        error: None,
        waiting_question: None,
        executor_notice: None,
        pending_ask: None,
        pending_approval: None,
        archived: false,
        plan_steps: Vec::new(),
        review_receipts,
        approved_extra_paths: Vec::new(),
        last_input_is_human_origin: false,
        last_board_seq: None,
        wake_on_board: None,
        changed_files: Vec::new(),
        latest_verification: None,
        prose_updates: Vec::new(),
    }
}

fn seed_default_tasks() -> Vec<(u64, TaskSnapshot)> {
    vec![
        (
            1,
            build_seed_snapshot(
                "task-worker-chips",
                "拼装 C1~C7 业务大芯片与 WASM 增量挂载",
                SubagentRole::Worker,
                TaskStatus::Running,
                6,
                false,
            ),
        ),
        (
            2,
            build_seed_snapshot(
                "task-reviewer-gate",
                "独立门禁校验：0 蓝色微点 & Clippy -D warnings",
                SubagentRole::Reviewer,
                TaskStatus::ReadyForReview,
                3,
                true,
            ),
        ),
        (
            3,
            build_seed_snapshot(
                "task-auditor-patrol",
                "隐式巡检：跨端离线 WASM 首屏协议一致性审计",
                SubagentRole::Auditor,
                TaskStatus::Succeeded,
                4,
                true,
            ),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_reduces_project_switch_top5_bugs_batch_approval_and_slash_compact() {
        let mut store = UiV2AppStore::new(392);
        assert_eq!(store.scene, PrimaryScene::CeoOriginHome);
        assert_eq!(store.ceo_pulse_dot(), DotSemantic::Abnormal);

        store
            .apply_action(UiV2Action::SelectProject {
                project_id: "humanagent".into(),
            })
            .unwrap();
        assert_eq!(store.scene, PrimaryScene::ProjectExplicitSession);

        // Select Top-5 P0->P3 bugs and dispatch
        store.apply_action(UiV2Action::SelectTop5Bugs).unwrap();
        assert_eq!(store.bug_selection.len(), 3);
        store
            .apply_action(UiV2Action::SubmitTriage {
                domain: "bugs".into(),
                approve: true,
            })
            .unwrap();
        assert!(store.bugs.iter().all(|b| b.dispatched));

        // Batch approve pending TKT-204 items -> CEO pulse dot turns green (Normal)!
        store
            .apply_action(UiV2Action::SubmitTriage {
                domain: "approvals".into(),
                approve: true,
            })
            .unwrap();
        assert!(store.approval_items.is_empty());
        assert_eq!(store.ceo_pulse_dot(), DotSemantic::Normal);

        // Slash /compact reduces context token footprint
        store
            .apply_action(UiV2Action::SubmitPrompt {
                text: "/compact".into(),
            })
            .unwrap();
        assert_eq!(store.provider_model.context_used_tokens, 14_200);
    }
}
