//! Tier-0 Operator `O02 icon_glyph_op`: Codex-Style Plump Hollow 24x24 Vector Icon System (`ha_ui::icons`).
//!
//! Enforces the UI V2 strict monochrome + dual-semantic color contract:
//! - Base geometry: hollow rounded monoline SVG paths (`viewBox="0 0 24 24"`, `fill="none"`,
//!   `stroke="currentColor"`, `stroke-linecap="round"`, `stroke-linejoin="round"`).
//! - Optical stroke weight: `2.0` at `<= 18px`, `1.9` at `> 18px` for balanced visual density.
//! - Semantic micro-dots (`r=2.4` on `24x24` grid with `var(--bg)` halo knockout):
//!   - `DotSemantic::Normal` -> `var(--status-success)` (green: healthy, online, running, verified)
//!   - `DotSemantic::Abnormal` -> `var(--status-danger)` (red: error, blocked, approval needed)
//!   - `DotSemantic::None` -> pure monochrome `currentColor` base (zero blue anywhere).

use ha_config::tool_display_row;
#[cfg(test)]
use ha_config::TOOL_DISPLAY_TABLE;
use pipeline_runtime::operators::mux;
use serde::{Deserialize, Serialize};

pub const DOT_GREEN_HEX: &str = "var(--status-success)";
pub const DOT_RED_HEX: &str = "var(--status-danger)";

/// Two-color common-sense status dot semantics (strictly zero blue).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DotSemantic {
    #[default]
    None,
    /// Healthy, online, running normally, or verification passed (`var(--status-success)`).
    Normal,
    /// Error, blocked awaiting human decision, high-severity defect, or stopped (`var(--status-danger)`).
    Abnormal,
}

impl DotSemantic {
    pub const fn hex_color(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Normal => Some(DOT_GREEN_HEX),
            Self::Abnormal => Some(DOT_RED_HEX),
        }
    }

    pub const fn css_dot_class(self) -> &'static str {
        match self {
            Self::None => "status-dot is-muted",
            Self::Normal => "status-dot is-ok",
            Self::Abnormal => "status-dot is-prob",
        }
    }
}

/// Complete 58-icon inventory across App Brand, Agent Tool-Calls, Panels, System/Actions, and Swarm Roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IconId {
    // 1. App Brand & Four-Corner Chrome (6)
    AppMark,
    CeoHome,
    SpaceMenu,
    VoiceWave,
    PulseCkpt,
    BentoGrid,

    // 2. Agent Tool-Call Micro-Icons (10)
    ToolBash,
    ToolRead,
    ToolEdit,
    ToolSearch,
    ToolBrowser,
    ToolMedia,
    ToolSubagent,
    ToolAudit,
    ToolMemory,
    ToolGuard,

    // 3. Project Center Panels & Global Views (15)
    PanelBoard,
    PanelGraph,
    PanelDesign,
    PanelOverview,
    PanelBugs,
    PanelTickets,
    PanelMembers,
    PanelPatrol,
    PanelBrowser,
    PanelInbox,
    PanelMemory,
    PanelStats,
    PanelHistory,
    PanelNodes,
    PanelWorkspaces,

    // 4. Dual-Layer Settings, Network Profiles & Deliverable Actions (20)
    SysGear,
    NetTailscale,
    NetLan,
    NetRelay,
    NetLocal,
    SysAccount,
    SysHost,
    SysProvider,
    SysQqbot,
    SysOta,
    ActFolder,
    ActPin,
    ActRerun,
    ActCopy,
    ActEdit,
    ActFork,
    ActMore,
    ActShare,
    ActTheme,
    ActPause,
    ActPlay,
    ActPlus,
    ActClose,
    ActExpand,
    ActCollapse,
    ActCheck,
    ActReject,
    DelivMd,

    // 5. Swarm Role Icons (7 distinct monochrome geometric symbols)
    AgentCeo,
    AgentExplicit,
    AgentImplicit,
    AgentLead,
    AgentWorker,
    AgentReviewer,
    AgentAuditor,
    AgentTechMaster,
}

#[derive(Debug, Clone, Copy)]
pub struct IconGlyphRow {
    pub id: IconId,
    pub key: &'static str,
    pub label: &'static str,
    pub svg_inner: &'static str,
}

/// Single authoritative table of Codex-style plump hollow `24x24` vector SVG glyphs (61 total).
pub static HA_ICON_TABLE: &[IconGlyphRow] = &[
    // 1. App Brand & Four-Corner Chrome
    IconGlyphRow {
        id: IconId::AppMark,
        key: "app_mark",
        label: "HumanAgent 主图标",
        svg_inner: r#"<rect x="3.5" y="3.5" width="17" height="17" rx="4.5"/><path d="M8.5 8v8M15.5 8v8M8.5 12h7"/>"#,
    },
    IconGlyphRow {
        id: IconId::CeoHome,
        key: "ceo_home",
        label: "主页 CEO",
        svg_inner: r#"<path d="M3.8 10.6L12 3.8l8.2 6.8v7.4a2.2 2.2 0 0 1-2.2 2.2H6a2.2 2.2 0 0 1-2.2-2.2v-7.4z"/><path d="M9.4 20.2v-5.6a1.4 1.4 0 0 1 1.4-1.4h2.4a1.4 1.4 0 0 1 1.4 1.4v5.6"/>"#,
    },
    IconGlyphRow {
        id: IconId::SpaceMenu,
        key: "space_menu",
        label: "左上空间切换",
        svg_inner: r#"<rect x="3.5" y="4.2" width="17" height="15.6" rx="2.6"/><path d="M9.2 4.4v15.2"/>"#,
    },
    IconGlyphRow {
        id: IconId::VoiceWave,
        key: "voice_wave",
        label: "语音直通",
        svg_inner: r#"<path d="M4.6 10.2v3.6M8.8 6.4v11.2M13.2 4.2v15.6M17.4 8.2v7.6M20.8 10.8v2.4"/>"#,
    },
    IconGlyphRow {
        id: IconId::PulseCkpt,
        key: "pulse_ckpt",
        label: "审批与三层存档",
        svg_inner: r#"<circle cx="12" cy="12" r="8.6"/><path d="M8.4 12.2l2.4 2.4 4.8-5"/>"#,
    },
    IconGlyphRow {
        id: IconId::BentoGrid,
        key: "bento_grid",
        label: "工作台百宝箱",
        svg_inner: r#"<rect x="3.5" y="3.5" width="7.2" height="9.4" rx="2.1"/><rect x="13.3" y="3.5" width="7.2" height="6" rx="2.1"/><rect x="13.3" y="12.1" width="7.2" height="8.4" rx="2.1"/><rect x="3.5" y="15.5" width="7.2" height="5" rx="2.1"/>"#,
    },
    // 2. Agent Tool-Call Micro-Icons
    IconGlyphRow {
        id: IconId::ToolBash,
        key: "tool_bash",
        label: "命令执行",
        svg_inner: r#"<rect x="3.2" y="4.2" width="17.6" height="15.6" rx="2.8"/><path d="M7.2 9.4l3 2.6-3 2.6M12.2 14.8h4.6"/>"#,
    },
    IconGlyphRow {
        id: IconId::ToolRead,
        key: "tool_read",
        label: "读取文件",
        svg_inner: r#"<path d="M6.2 3.4h7.4l4.8 4.8v10.4a2 2 0 0 1-2 2H6.2a2 2 0 0 1-2-2V5.4a2 2 0 0 1 2-2z"/><path d="M13.2 3.6v4.8h4.8M8.2 12.8h7.6M8.2 16.4h5.2"/>"#,
    },
    IconGlyphRow {
        id: IconId::ToolEdit,
        key: "tool_edit",
        label: "代码编辑",
        svg_inner: r#"<rect x="3.4" y="3.4" width="17.2" height="17.2" rx="3"/><path d="M12 7.4v5.2M9.4 10h5.2M8.4 16.2h7.2"/>"#,
    },
    IconGlyphRow {
        id: IconId::ToolSearch,
        key: "tool_search",
        label: "全局检索",
        svg_inner: r#"<circle cx="10.8" cy="10.8" r="7.2"/><path d="M16.1 16.1l4.4 4.4"/>"#,
    },
    IconGlyphRow {
        id: IconId::ToolBrowser,
        key: "tool_browser",
        label: "视口采样",
        svg_inner: r#"<rect x="3.2" y="4" width="17.6" height="16" rx="2.8"/><path d="M3.4 8.4h17.2"/><circle cx="6.8" cy="6.2" r="0.7" fill="currentColor" stroke="none"/><circle cx="9.6" cy="6.2" r="0.7" fill="currentColor" stroke="none"/><path d="M11 12.6l5.2 2.2-2.2 1-1 2.2L11 12.6z"/>"#,
    },
    IconGlyphRow {
        id: IconId::ToolMedia,
        key: "tool_media",
        label: "图像与交付",
        svg_inner: r#"<rect x="3.4" y="4" width="17.2" height="16" rx="2.8"/><circle cx="8.6" cy="9.2" r="1.7"/><path d="M4 17l4.6-4.5 3.6 3.5 3-2.9 4.8 4.6"/>"#,
    },
    IconGlyphRow {
        id: IconId::ToolSubagent,
        key: "tool_subagent",
        label: "子任务委派",
        svg_inner: r#"<circle cx="12" cy="5.2" r="2.7"/><circle cx="6.2" cy="18.6" r="2.7"/><circle cx="17.8" cy="18.6" r="2.7"/><path d="M12 7.9v2.3a2.2 2.2 0 0 1-2.2 2.2H8.4a2.2 2.2 0 0 0-2.2 2.2v1.3M12 10.2a2.2 2.2 0 0 0 2.2 2.2h1.4a2.2 2.2 0 0 1 2.2 2.2v1.3"/>"#,
    },
    IconGlyphRow {
        id: IconId::ToolAudit,
        key: "tool_audit",
        label: "独立审计校验",
        svg_inner: r#"<path d="M12 2.9l7.2 2.75a1.4 1.4 0 0 1 .9 1.31v4.78c0 4.55-3.05 7.94-7.44 9.28a2.2 2.2 0 0 1-1.32 0C6.95 19.68 3.9 16.29 3.9 11.74V6.96a1.4 1.4 0 0 1 .9-1.31L12 2.9z"/><path d="M8.6 12.15l2.35 2.35 4.55-4.75"/>"#,
    },
    IconGlyphRow {
        id: IconId::ToolMemory,
        key: "tool_memory",
        label: "记忆与存档",
        svg_inner: r#"<rect x="6" y="6" width="12" height="12" rx="2.4"/><rect x="9.4" y="9.4" width="5.2" height="5.2" rx="1"/><path d="M9.4 3.2v2.8M14.6 3.2v2.8M9.4 18v2.8M14.6 18v2.8M3.2 9.4H6M3.2 14.6H6M18 9.4h2.8M18 14.6h2.8"/>"#,
    },
    IconGlyphRow {
        id: IconId::ToolGuard,
        key: "tool_guard",
        label: "权限围栏与裁决",
        svg_inner: r#"<rect x="4.6" y="10.4" width="14.8" height="10" rx="2.6"/><path d="M8 10.4V7.6a4 4 0 0 1 8 0v2.8"/><circle cx="12" cy="15.2" r="1.2" fill="currentColor" stroke="none"/>"#,
    },
    // 3. Project Center Panels & Global Views
    IconGlyphRow {
        id: IconId::PanelBoard,
        key: "p_board",
        label: "Board 五泳道看板",
        svg_inner: r#"<rect x="3.4" y="3.8" width="4.6" height="16.4" rx="1.6"/><rect x="9.7" y="3.8" width="4.6" height="11.6" rx="1.6"/><rect x="16" y="3.8" width="4.6" height="14.4" rx="1.6"/>"#,
    },
    IconGlyphRow {
        id: IconId::PanelGraph,
        key: "p_graph",
        label: "Graph 拓扑图",
        svg_inner: r#"<circle cx="5.8" cy="12" r="2.7"/><circle cx="18" cy="6.2" r="2.7"/><circle cx="18" cy="17.8" r="2.7"/><path d="M8.3 10.8l7.2-3.4M8.3 13.2l7.2 3.4"/>"#,
    },
    IconGlyphRow {
        id: IconId::PanelDesign,
        key: "p_design",
        label: "Design 协同设计",
        svg_inner: r#"<path d="M13.6 3.8l6.6 6.6-2.2 2.2-6.6-6.6 2.2-2.2z"/><path d="M11.6 6.2L5.6 8.3a1.6 1.6 0 0 0-1.05 1.15L3.3 19.6a1 1 0 0 0 1.12 1.12l10.15-1.25a1.6 1.6 0 0 0 1.15-1.05l2.1-6"/><path d="M3.9 20.1l6-6"/><circle cx="11.3" cy="12.7" r="1.85"/>"#,
    },
    IconGlyphRow {
        id: IconId::PanelOverview,
        key: "p_overview",
        label: "Overview 项目总览",
        svg_inner: r#"<rect x="3.5" y="3.5" width="7.2" height="9.4" rx="2.1"/><rect x="13.3" y="3.5" width="7.2" height="6" rx="2.1"/><rect x="13.3" y="12.1" width="7.2" height="8.4" rx="2.1"/><rect x="3.5" y="15.5" width="7.2" height="5" rx="2.1"/>"#,
    },
    IconGlyphRow {
        id: IconId::PanelBugs,
        key: "p_bugs",
        label: "Bugs 缺陷账本",
        svg_inner: r#"<path d="M9.4 7.6V6.2a2.6 2.6 0 0 1 5.2 0v1.4"/><rect x="7" y="7.6" width="10" height="12.4" rx="5"/><path d="M12 11.4v8.5M7.5 11.4h9"/><path d="M3.6 9.8l3.2 1.2M20.4 9.8l-3.2 1.2M3.2 14.3H7M17 14.3h3.8M4.2 18.8l3-1.4M19.8 18.8l-3-1.4"/>"#,
    },
    IconGlyphRow {
        id: IconId::PanelTickets,
        key: "p_tickets",
        label: "Tickets 协作工单",
        svg_inner: r#"<path d="M3.4 7.2a2 2 0 0 1 2-2h13.2a2 2 0 0 1 2 2v2.4a2.4 2.4 0 0 0 0 4.8v2.4a2 2 0 0 1-2 2H5.4a2 2 0 0 1-2-2v-2.4a2.4 2.4 0 0 0 0-4.8V7.2z"/><path d="M8.8 12.1l2.2 2.2 4.4-4.6"/>"#,
    },
    IconGlyphRow {
        id: IconId::PanelMembers,
        key: "p_members",
        label: "Members 成员状态",
        svg_inner: r#"<circle cx="9.2" cy="8.2" r="3.2"/><path d="M3.4 19.2c0-3.2 2.6-5.4 5.8-5.4s5.8 2.2 5.8 5.4"/><circle cx="17" cy="9" r="2.3"/><path d="M17.2 14.2c2.1.4 3.4 1.9 3.4 4.2"/>"#,
    },
    IconGlyphRow {
        id: IconId::PanelPatrol,
        key: "p_patrol",
        label: "Patrol 定时巡检",
        svg_inner: r#"<path d="M19.07 4.93A10 10 0 1 1 12 2"/><path d="M16.24 7.76A6 6 0 1 1 12 6"/><circle cx="12" cy="12" r="1.25" fill="currentColor" stroke="none"/><path d="M12 12l6.1-6.1"/>"#,
    },
    IconGlyphRow {
        id: IconId::PanelBrowser,
        key: "p_browser",
        label: "Browser 画面接管",
        svg_inner: r#"<rect x="3.2" y="4" width="17.6" height="16" rx="2.8"/><path d="M3.4 8.4h17.2"/><path d="M9.6 11.4l6.2 2.6-2.7 1.1-1.1 2.7-2.4-6.4z"/>"#,
    },
    IconGlyphRow {
        id: IconId::PanelInbox,
        key: "p_inbox",
        label: "审批收件箱",
        svg_inner: r#"<path d="M3.6 13.4l2.05-7.1A2.4 2.4 0 0 1 7.95 4.6h8.1a2.4 2.4 0 0 1 2.3 1.7l2.05 7.1"/><path d="M3.4 13.4h4.7a1 1 0 0 1 .88.53l.72 1.34a1.5 1.5 0 0 0 1.32.78h1.96a1.5 1.5 0 0 0 1.32-.78l.72-1.34a1 1 0 0 1 .88-.53h4.7v3.6a2.6 2.6 0 0 1-2.6 2.6H6a2.6 2.6 0 0 1-2.6-2.6v-3.6z"/><path d="M12 8.2v3.6M9.9 10.1L12 12.1l2.1-2"/>"#,
    },
    IconGlyphRow {
        id: IconId::PanelMemory,
        key: "p_memory",
        label: "全局记忆中心",
        svg_inner: r#"<path d="M11.35 3.35a1.5 1.5 0 0 1 1.3 0l7.45 3.7a.9.9 0 0 1 0 1.6l-7.45 3.7a1.5 1.5 0 0 1-1.3 0L3.9 8.65a.9.9 0 0 1 0-1.6l7.45-3.7z"/><path d="M3.8 12.5l7.55 3.75a1.5 1.5 0 0 0 1.3 0l7.55-3.75"/><path d="M3.8 16.5l7.55 3.75a1.5 1.5 0 0 0 1.3 0l7.55-3.75"/>"#,
    },
    IconGlyphRow {
        id: IconId::PanelStats,
        key: "p_stats",
        label: "算力与用量监控",
        svg_inner: r#"<path d="M3.4 20h17.2"/><rect x="4.5" y="12.4" width="3.8" height="7.6" rx="1.6"/><rect x="10.1" y="8.2" width="3.8" height="11.8" rx="1.6"/><rect x="15.7" y="4.2" width="3.8" height="15.8" rx="1.6"/>"#,
    },
    IconGlyphRow {
        id: IconId::PanelHistory,
        key: "p_history",
        label: "任务历史",
        svg_inner: r#"<path d="M3.8 12a8.2 8.2 0 1 0 2.4-5.8L3.8 8.6"/><path d="M3.8 4.4v4.2H8"/><path d="M12 7.6V12l3 2"/>"#,
    },
    IconGlyphRow {
        id: IconId::PanelNodes,
        key: "p_nodes",
        label: "远程节点监控",
        svg_inner: r#"<rect x="3.4" y="3.9" width="17.2" height="6.8" rx="2.3"/><rect x="3.4" y="13.3" width="17.2" height="6.8" rx="2.3"/><circle cx="7.4" cy="7.3" r="1.15" fill="currentColor" stroke="none"/><circle cx="7.4" cy="16.7" r="1.15" fill="currentColor" stroke="none"/><path d="M11.2 7.3h5.4M11.2 16.7h5.4"/>"#,
    },
    IconGlyphRow {
        id: IconId::PanelWorkspaces,
        key: "p_workspaces",
        label: "工作空间管理",
        svg_inner: r#"<path d="M3.2 7.3a2.6 2.6 0 0 1 2.6-2.6h3.85c.68 0 1.32.32 1.73.86l1.02 1.34h5.8a2.6 2.6 0 0 1 2.6 2.6v7.2a2.6 2.6 0 0 1-2.6 2.6H5.8a2.6 2.6 0 0 1-2.6-2.6V7.3z"/><path d="M12 11.4v4.8M9.6 13.8h4.8"/>"#,
    },
    // 4. Dual-Layer Settings, Network Profiles & Deliverable Actions
    IconGlyphRow {
        id: IconId::SysGear,
        key: "sys_gear",
        label: "全局系统配置",
        svg_inner: r#"<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3.2"/>"#,
    },
    IconGlyphRow {
        id: IconId::NetTailscale,
        key: "net_tailscale",
        label: "Tailscale 组网",
        svg_inner: r#"<circle cx="5.2" cy="12" r="2.2"/><circle cx="12" cy="5.2" r="2.2"/><circle cx="18.8" cy="12" r="2.2"/><circle cx="12" cy="18.8" r="2.2"/><path d="M6.8 10.4l3.6-3.6M13.6 6.8l3.6 3.6M6.8 13.6l3.6 3.6M13.6 17.2l3.6-3.6"/>"#,
    },
    IconGlyphRow {
        id: IconId::NetLan,
        key: "net_lan",
        label: "局域网本地 IP",
        svg_inner: r#"<rect x="9.2" y="3.4" width="5.6" height="4.4" rx="1.4"/><rect x="3.4" y="16.2" width="5.6" height="4.4" rx="1.4"/><rect x="15" y="16.2" width="5.6" height="4.4" rx="1.4"/><path d="M12 7.8v4.2M6.2 16.2V12h11.6v4.2"/>"#,
    },
    IconGlyphRow {
        id: IconId::NetRelay,
        key: "net_relay",
        label: "ZTerm 跨机中继",
        svg_inner: r#"<path d="M6.8 18.2h10.4a4.2 4.2 0 0 0 .5-8.37A5.8 5.8 0 0 0 6.6 8.2a4.4 4.4 0 0 0 .2 10z"/><path d="M9 13.4h6M12.8 11.2l2.2 2.2-2.2 2.2"/>"#,
    },
    IconGlyphRow {
        id: IconId::NetLocal,
        key: "net_local",
        label: "本机回环直连",
        svg_inner: r#"<rect x="3.2" y="4.2" width="17.6" height="12.2" rx="2.4"/><path d="M8.2 20h7.6M12 16.4V20"/>"#,
    },
    IconGlyphRow {
        id: IconId::SysAccount,
        key: "sys_account",
        label: "ZTerm 登录账号",
        svg_inner: r#"<circle cx="12" cy="12" r="8.8"/><circle cx="12" cy="9.4" r="2.7"/><path d="M6.9 18.2c1.1-2.5 2.9-3.8 5.1-3.8s4 1.3 5.1 3.8"/>"#,
    },
    IconGlyphRow {
        id: IconId::SysHost,
        key: "sys_host",
        label: "远端主机节点",
        svg_inner: r#"<rect x="3.4" y="3.9" width="17.2" height="6.8" rx="2.3"/><rect x="3.4" y="13.3" width="17.2" height="6.8" rx="2.3"/><circle cx="7.4" cy="7.3" r="1.15" fill="currentColor" stroke="none"/><circle cx="7.4" cy="16.7" r="1.15" fill="currentColor" stroke="none"/><path d="M11.2 7.3h5.4M11.2 16.7h5.4"/>"#,
    },
    IconGlyphRow {
        id: IconId::SysProvider,
        key: "sys_provider",
        label: "Provider 路由池",
        svg_inner: r#"<rect x="3.5" y="3.5" width="7.2" height="7.2" rx="2"/><rect x="13.3" y="3.5" width="7.2" height="7.2" rx="2"/><rect x="3.5" y="13.3" width="7.2" height="7.2" rx="2"/><rect x="13.3" y="13.3" width="7.2" height="7.2" rx="2"/>"#,
    },
    IconGlyphRow {
        id: IconId::SysQqbot,
        key: "sys_qqbot",
        label: "QQ Bot 网关",
        svg_inner: r#"<rect x="4" y="6.8" width="16" height="12.8" rx="4.2"/><path d="M12 3.2v3.6M9.2 15.8h5.6"/><circle cx="9" cy="12.4" r="1.1" fill="currentColor" stroke="none"/><circle cx="15" cy="12.4" r="1.1" fill="currentColor" stroke="none"/>"#,
    },
    IconGlyphRow {
        id: IconId::SysOta,
        key: "sys_ota",
        label: "无感 OTA 热更新",
        svg_inner: r#"<path d="M19.4 9.6A7.8 7.8 0 0 0 5.6 7.4M4.6 3.8v3.8h3.8"/><path d="M4.6 14.4a7.8 7.8 0 0 0 13.8 2.2M19.4 20.2v-3.8h-3.8"/>"#,
    },
    IconGlyphRow {
        id: IconId::ActFolder,
        key: "act_folder",
        label: "工作区与路径",
        svg_inner: r#"<path d="M3.2 7.3a2.6 2.6 0 0 1 2.6-2.6h3.85c.68 0 1.32.32 1.73.86l1.02 1.34h5.8a2.6 2.6 0 0 1 2.6 2.6v7.2a2.6 2.6 0 0 1-2.6 2.6H5.8a2.6 2.6 0 0 1-2.6-2.6V7.3z"/><path d="M3.5 9.8h17"/>"#,
    },
    IconGlyphRow {
        id: IconId::ActPin,
        key: "act_pin",
        label: "置顶项目",
        svg_inner: r#"<path d="M14.6 4.2l5.2 5.2-2.2 2.2-3.2 1.2-2.9 2.9 1.4 1.4-1.8 1.8-3.8-3.8L3.6 19.8l-.8-.8 4.7-4.7-3.8-3.8 1.8-1.8 1.4 1.4 2.9-2.9 1.2-3.2 2.2-2.2z"/>"#,
    },
    IconGlyphRow {
        id: IconId::ActRerun,
        key: "act_rerun",
        label: "指定轮次重跑",
        svg_inner: r#"<path d="M4.8 12a7.2 7.2 0 1 1 2.1 5.1M4.6 7.4v4.4H9"/>"#,
    },
    IconGlyphRow {
        id: IconId::ActCopy,
        key: "act_copy",
        label: "复制内容",
        svg_inner: r#"<rect x="8.6" y="8.6" width="11.4" height="11.4" rx="2.6"/><path d="M15.4 8.6V6.6a2.6 2.6 0 0 0-2.6-2.6H6.6A2.6 2.6 0 0 0 4 6.6v6.2a2.6 2.6 0 0 0 2.6 2.6h2"/>"#,
    },
    IconGlyphRow {
        id: IconId::ActEdit,
        key: "act_edit",
        label: "修改消息",
        svg_inner: r#"<path d="M15.6 4.2l4.2 4.2-11.2 11.2-4.8 1 1-4.8L15.6 4.2z"/><path d="M13.6 6.2l4.2 4.2"/>"#,
    },
    IconGlyphRow {
        id: IconId::ActFork,
        key: "act_fork",
        label: "从此轮分叉",
        svg_inner: r#"<path d="M14.2 6l5.4 5-5.4 5"/><path d="M19.2 11H9.8a5.4 5.4 0 0 0-5.4 5.4v2.2"/>"#,
    },
    IconGlyphRow {
        id: IconId::ActMore,
        key: "act_more",
        label: "更多操作",
        svg_inner: r#"<circle cx="6" cy="12" r="1.4" fill="currentColor" stroke="none"/><circle cx="12" cy="12" r="1.4" fill="currentColor" stroke="none"/><circle cx="18" cy="12" r="1.4" fill="currentColor" stroke="none"/>"#,
    },
    IconGlyphRow {
        id: IconId::ActShare,
        key: "act_share",
        label: "跨端安全短链",
        svg_inner: r#"<circle cx="17.8" cy="5.8" r="2.4"/><circle cx="6.2" cy="12" r="2.4"/><circle cx="17.8" cy="18.2" r="2.4"/><path d="M8.3 10.8l7.3-3.8M8.3 13.2l7.3 3.8"/>"#,
    },
    IconGlyphRow {
        id: IconId::ActTheme,
        key: "act_theme",
        label: "切换深浅主题",
        svg_inner: r#"<path d="M19.6 14.5A8 8 0 0 1 9.5 4.4a8.4 8.4 0 1 0 10.1 10.1z"/>"#,
    },
    IconGlyphRow {
        id: IconId::ActPause,
        key: "act_pause",
        label: "暂停运行",
        svg_inner: r#"<rect x="6" y="4.8" width="4.4" height="14.4" rx="1.6"/><rect x="13.6" y="4.8" width="4.4" height="14.4" rx="1.6"/>"#,
    },
    IconGlyphRow {
        id: IconId::ActPlay,
        key: "act_play",
        label: "恢复运行",
        svg_inner: r#"<path d="M7.2 5.4l11.2 6.6-11.2 6.6a1 1 0 0 1-1.5-.86V6.26a1 1 0 0 1 1.5-.86z"/>"#,
    },
    IconGlyphRow {
        id: IconId::ActPlus,
        key: "act_plus",
        label: "新建添加",
        svg_inner: r#"<path d="M12 5v14M5 12h14"/>"#,
    },
    IconGlyphRow {
        id: IconId::ActClose,
        key: "act_close",
        label: "关闭",
        svg_inner: r#"<path d="M6.4 6.4l11.2 11.2M17.6 6.4L6.4 17.6"/>"#,
    },
    IconGlyphRow {
        id: IconId::ActExpand,
        key: "act_expand",
        label: "展开",
        svg_inner: r#"<path d="M6.5 9.5L12 15l5.5-5.5"/>"#,
    },
    IconGlyphRow {
        id: IconId::ActCollapse,
        key: "act_collapse",
        label: "收起",
        svg_inner: r#"<path d="M6.5 14.5L12 9l5.5 5.5"/>"#,
    },
    IconGlyphRow {
        id: IconId::ActCheck,
        key: "act_check",
        label: "批准通过",
        svg_inner: r#"<path d="M4.8 12.6l4.6 4.6 9.8-10"/>"#,
    },
    IconGlyphRow {
        id: IconId::ActReject,
        key: "act_reject",
        label: "驳回拒绝",
        svg_inner: r#"<circle cx="12" cy="12" r="8.6"/><path d="M8.8 8.8l6.4 6.4M15.2 8.8l-6.4 6.4"/>"#,
    },
    IconGlyphRow {
        id: IconId::DelivMd,
        key: "deliv_md",
        label: "Markdown 文档",
        svg_inner: r#"<rect x="3" y="4.8" width="18" height="14.4" rx="2.8"/><path d="M6.6 15.2V8.8l2.7 3.2 2.7-3.2v6.4M16.2 8.8v6.4m0 0l-2-2.1m2 2.1l2-2.1"/>"#,
    },
    // 5. Swarm Role Icons (strictly Codex-style plump hollow monochrome geometric symbols)
    IconGlyphRow {
        id: IconId::AgentCeo,
        key: "agent_ceo",
        label: "CEO 全局总控",
        svg_inner: r#"<path d="M4.1 17.3L3.1 9.1a1 1 0 0 1 1.6-.92l3.45 2.55a1 1 0 0 0 1.44-.27L11.2 7.3a.92.92 0 0 1 1.6 0l1.61 3.16a1 1 0 0 0 1.44.27l3.45-2.55a1 1 0 0 1 1.6.92l-1 8.2a2.2 2.2 0 0 1-2.18 1.92H6.28a2.2 2.2 0 0 1-2.18-1.92z"/><path d="M6.8 15.9h10.4"/>"#,
    },
    IconGlyphRow {
        id: IconId::AgentExplicit,
        key: "agent_explicit",
        label: "前台交互",
        svg_inner: r#"<path d="M4.2 15.8V7.6a3.4 3.4 0 0 1 3.4-3.4h8.8a3.4 3.4 0 0 1 3.4 3.4v6.2a3.4 3.4 0 0 1-3.4 3.4H9.4l-4.1 2.7a.75.75 0 0 1-1.1-.66z"/><path d="M8.6 9.8h6.8M8.6 13.4h4.2"/>"#,
    },
    IconGlyphRow {
        id: IconId::AgentImplicit,
        key: "agent_implicit",
        label: "后台编排",
        svg_inner: r#"<circle cx="12" cy="5.2" r="2.7"/><circle cx="6.2" cy="18.6" r="2.7"/><circle cx="17.8" cy="18.6" r="2.7"/><path d="M12 7.9v2.3a2.2 2.2 0 0 1-2.2 2.2H8.4a2.2 2.2 0 0 0-2.2 2.2v1.3"/><path d="M12 10.2a2.2 2.2 0 0 0 2.2 2.2h1.4a2.2 2.2 0 0 1 2.2 2.2v1.3"/>"#,
    },
    IconGlyphRow {
        id: IconId::AgentLead,
        key: "agent_lead",
        label: "Lead 编排",
        svg_inner: r#"<circle cx="12" cy="5.2" r="2.7"/><circle cx="6.2" cy="18.6" r="2.7"/><circle cx="17.8" cy="18.6" r="2.7"/><path d="M12 7.9v2.3a2.2 2.2 0 0 1-2.2 2.2H8.4a2.2 2.2 0 0 0-2.2 2.2v1.3"/><path d="M12 10.2a2.2 2.2 0 0 0 2.2 2.2h1.4a2.2 2.2 0 0 1 2.2 2.2v1.3"/>"#,
    },
    IconGlyphRow {
        id: IconId::AgentWorker,
        key: "agent_worker",
        label: "Worker 执行手",
        svg_inner: r#"<path d="M14.6 4.4a5.4 5.4 0 0 0-5.1 7.15l-5.35 5.35a2.15 2.15 0 0 0 3.04 3.04l5.35-5.35a5.4 5.4 0 0 0 7.15-5.1 4.2 4.2 0 0 0-.2-1.25l-2.92 2.92a1.3 1.3 0 0 1-1.84 0l-1.45-1.45a1.3 1.3 0 0 1 0-1.84l2.92-2.92a4.2 4.2 0 0 0-1.6-.5z"/>"#,
    },
    IconGlyphRow {
        id: IconId::AgentReviewer,
        key: "agent_reviewer",
        label: "Reviewer 审查员",
        svg_inner: r#"<path d="M12 2.9l7.2 2.75a1.4 1.4 0 0 1 .9 1.31v4.78c0 4.55-3.05 7.94-7.44 9.28a2.2 2.2 0 0 1-1.32 0C6.95 19.68 3.9 16.29 3.9 11.74V6.96a1.4 1.4 0 0 1 .9-1.31L12 2.9z"/><path d="M8.6 12.15l2.35 2.35 4.55-4.75"/>"#,
    },
    IconGlyphRow {
        id: IconId::AgentAuditor,
        key: "agent_auditor",
        label: "Auditor 审计员",
        svg_inner: r#"<circle cx="10.8" cy="10.8" r="7.4"/><path d="M16.2 16.2l4.5 4.5"/><path d="M10.8 7.4l3.1 3.4-3.1 3.4-3.1-3.4z"/>"#,
    },
    IconGlyphRow {
        id: IconId::AgentTechMaster,
        key: "agent_tech_master",
        label: "技术大师",
        svg_inner: r#"<path d="M10.2 4.3l1.35 3.95a2.6 2.6 0 0 0 1.65 1.65l3.95 1.35a.55.55 0 0 1 0 1.04l-3.95 1.35a2.6 2.6 0 0 0-1.65 1.65l-1.35 3.95a.55.55 0 0 1-1.04 0l-1.35-3.95a2.6 2.6 0 0 0-1.65-1.65L2.21 12.29a.55.55 0 0 1 0-1.04l3.95-1.35a2.6 2.6 0 0 0 1.65-1.65L9.16 4.3a.55.55 0 0 1 1.04 0z" transform="translate(0.9 0.8)"/><path d="M19.3 3.4v4M17.3 5.4h4"/>"#,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskCartoonRoleKind {
    Lead,
    Worker,
    Reviewer,
    TechMaster,
}

#[derive(Debug, Clone, Copy)]
pub struct TaskCartoonRoleRule {
    pub subagent_role: Option<ha_types::SubagentRole>,
    pub is_tech_master_agent: Option<bool>,
    pub kind: TaskCartoonRoleKind,
    pub icon: IconId,
    pub badge_label: &'static str,
    pub css_mod: &'static str,
    pub role_rank_tier: u8,
    pub is_worker_slot_candidate: bool,
}

// @table:decisions object=TaskCartoonRole kind=role_avatar_display module=icons
pub const TASK_CARTOON_ROLE_TABLE: &[TaskCartoonRoleRule] = &[
    TaskCartoonRoleRule {
        subagent_role: Some(ha_types::SubagentRole::Worker),
        is_tech_master_agent: None,
        kind: TaskCartoonRoleKind::Worker,
        icon: IconId::AgentWorker,
        badge_label: "Worker",
        css_mod: "is-worker",
        role_rank_tier: 1,
        is_worker_slot_candidate: true,
    },
    TaskCartoonRoleRule {
        subagent_role: Some(ha_types::SubagentRole::Reviewer),
        is_tech_master_agent: None,
        kind: TaskCartoonRoleKind::Reviewer,
        icon: IconId::AgentReviewer,
        badge_label: "审查",
        css_mod: "is-reviewer",
        role_rank_tier: 1,
        is_worker_slot_candidate: true,
    },
    TaskCartoonRoleRule {
        subagent_role: Some(ha_types::SubagentRole::Auditor),
        is_tech_master_agent: None,
        kind: TaskCartoonRoleKind::Reviewer,
        icon: IconId::AgentAuditor,
        badge_label: "审查",
        css_mod: "is-reviewer",
        role_rank_tier: 1,
        is_worker_slot_candidate: true,
    },
    TaskCartoonRoleRule {
        subagent_role: Some(ha_types::SubagentRole::TechMaster),
        is_tech_master_agent: None,
        kind: TaskCartoonRoleKind::TechMaster,
        icon: IconId::AgentTechMaster,
        badge_label: "大师",
        css_mod: "is-lead",
        role_rank_tier: 0,
        is_worker_slot_candidate: false,
    },
    TaskCartoonRoleRule {
        subagent_role: None,
        is_tech_master_agent: Some(true),
        kind: TaskCartoonRoleKind::TechMaster,
        icon: IconId::AgentTechMaster,
        badge_label: "大师",
        css_mod: "is-lead",
        role_rank_tier: 0,
        is_worker_slot_candidate: false,
    },
    TaskCartoonRoleRule {
        subagent_role: None,
        is_tech_master_agent: Some(false),
        kind: TaskCartoonRoleKind::Lead,
        icon: IconId::AgentImplicit,
        badge_label: "Lead",
        css_mod: "is-lead",
        role_rank_tier: 0,
        is_worker_slot_candidate: false,
    },
];

/// Resolves a `TaskSnapshot` directly through `TASK_CARTOON_ROLE_TABLE` with zero pre-table match.
pub fn resolve_task_cartoon_role_rule(snap: &ha_types::TaskSnapshot) -> &'static TaskCartoonRoleRule {
    let is_tech_master_agent = snap
        .agent_key
        .as_deref()
        .is_some_and(|k| k.ends_with(":tech_master"));
    appsdk_table_engine::find_rule(TASK_CARTOON_ROLE_TABLE, |r| {
        r.subagent_role == snap.subagent_role
            && r.is_tech_master_agent
                .is_none_or(|v| v == is_tech_master_agent)
    })
    .ok()
    .flatten()
    .unwrap_or(&TASK_CARTOON_ROLE_TABLE[5])
}

#[derive(Debug, Clone, Copy)]
struct ToolPrefixIconRule {
    prefix: &'static str,
    icon: IconId,
}

/// Declarative prefix/exact rule table mapping `TOOL_DISPLAY_TABLE` tool names to hollow icons.
const TOOL_PREFIX_ICON_TABLE: &[ToolPrefixIconRule] = &[
    ToolPrefixIconRule { prefix: "file.read", icon: IconId::ToolRead },
    ToolPrefixIconRule { prefix: "read_file", icon: IconId::ToolRead },
    ToolPrefixIconRule { prefix: "view_file", icon: IconId::ToolRead },
    ToolPrefixIconRule { prefix: "tool.help", icon: IconId::ToolRead },
    ToolPrefixIconRule { prefix: "mcp.", icon: IconId::ToolSearch },
    ToolPrefixIconRule { prefix: "file.write", icon: IconId::ToolEdit },
    ToolPrefixIconRule { prefix: "write_file", icon: IconId::ToolEdit },
    ToolPrefixIconRule { prefix: "file.edit", icon: IconId::ToolEdit },
    ToolPrefixIconRule { prefix: "edit_file", icon: IconId::ToolEdit },
    ToolPrefixIconRule { prefix: "plan.update", icon: IconId::ToolEdit },
    ToolPrefixIconRule { prefix: "code.", icon: IconId::ToolSearch },
    ToolPrefixIconRule { prefix: "grep_search", icon: IconId::ToolSearch },
    ToolPrefixIconRule { prefix: "find_by_name", icon: IconId::ToolSearch },
    ToolPrefixIconRule { prefix: "list_dir", icon: IconId::ToolSearch },
    ToolPrefixIconRule { prefix: "search_web", icon: IconId::ToolSearch },
    ToolPrefixIconRule { prefix: "bug.search", icon: IconId::ToolSearch },
    ToolPrefixIconRule { prefix: "browser.", icon: IconId::ToolBrowser },
    ToolPrefixIconRule { prefix: "image.", icon: IconId::ToolMedia },
    ToolPrefixIconRule { prefix: "file.deliver", icon: IconId::ToolMedia },
    ToolPrefixIconRule { prefix: "file.hub", icon: IconId::ToolMedia },
    ToolPrefixIconRule { prefix: "file.sync", icon: IconId::ToolMedia },
    ToolPrefixIconRule { prefix: "user.present", icon: IconId::ToolMedia },
    ToolPrefixIconRule { prefix: "present", icon: IconId::ToolMedia },
    ToolPrefixIconRule { prefix: "user.reply", icon: IconId::ToolMedia },
    ToolPrefixIconRule { prefix: "user.update", icon: IconId::ToolMedia },
    ToolPrefixIconRule { prefix: "checkpoint.", icon: IconId::ToolMemory },
    ToolPrefixIconRule { prefix: "memory.", icon: IconId::ToolMemory },
    ToolPrefixIconRule { prefix: "permission.", icon: IconId::ToolGuard },
    ToolPrefixIconRule { prefix: "approval.", icon: IconId::ToolGuard },
    ToolPrefixIconRule { prefix: "ask.", icon: IconId::ToolGuard },
    ToolPrefixIconRule { prefix: "review.", icon: IconId::ToolAudit },
    ToolPrefixIconRule { prefix: "task.accept", icon: IconId::ToolAudit },
    ToolPrefixIconRule { prefix: "task.reject", icon: IconId::ToolAudit },
    ToolPrefixIconRule { prefix: "ticket.resolve", icon: IconId::ToolAudit },
    ToolPrefixIconRule { prefix: "ticket.reject", icon: IconId::ToolAudit },
    ToolPrefixIconRule { prefix: "bug.", icon: IconId::PanelBugs },
    ToolPrefixIconRule { prefix: "ticket.", icon: IconId::PanelTickets },
    ToolPrefixIconRule { prefix: "patrol.", icon: IconId::PanelPatrol },
    ToolPrefixIconRule { prefix: "timer.", icon: IconId::PanelPatrol },
    ToolPrefixIconRule { prefix: "inbox.", icon: IconId::PanelInbox },
    ToolPrefixIconRule { prefix: "comm.", icon: IconId::PanelInbox },
    ToolPrefixIconRule { prefix: "board.", icon: IconId::PanelBoard },
    ToolPrefixIconRule { prefix: "scope.", icon: IconId::PanelOverview },
    ToolPrefixIconRule { prefix: "session.", icon: IconId::ToolSubagent },
    ToolPrefixIconRule { prefix: "swarm.", icon: IconId::ToolSubagent },
    ToolPrefixIconRule { prefix: "task.", icon: IconId::ToolSubagent },
    ToolPrefixIconRule { prefix: "turn.", icon: IconId::ToolSubagent },
    ToolPrefixIconRule { prefix: "remote.", icon: IconId::ToolBash },
    ToolPrefixIconRule { prefix: "exec", icon: IconId::ToolBash },
    ToolPrefixIconRule { prefix: "tool.call", icon: IconId::ToolBash },
];

/// Looks up an `IconGlyphRow` from `HA_ICON_TABLE` via `appsdk_table_engine`.
pub fn lookup_icon_glyph(id: IconId) -> &'static IconGlyphRow {
    match appsdk_table_engine::find_rule(HA_ICON_TABLE, |row| row.id == id) {
        Ok(Some(row)) => row,
        Ok(None) | Err(_) => &HA_ICON_TABLE[0],
    }
}

/// Looks up an `IconGlyphRow` by its string key (`"tool_bash"`, `"p_board"`, `"agent_ceo"`, etc.).
pub fn lookup_icon_by_key(key: &str) -> Option<&'static IconGlyphRow> {
    let trimmed = key.trim();
    appsdk_table_engine::find_rule(HA_ICON_TABLE, |row| row.key == trimmed)
        .ok()
        .flatten()
}

/// Resolves any kernel tool name (including all entries in `ha_config::TOOL_DISPLAY_TABLE`)
/// to its Codex-style hollow `IconId` and localized Chinese label.
pub fn resolve_tool_display_icon(tool_name: &str) -> (IconId, &'static str) {
    let trimmed = tool_name.trim();
    let label = tool_display_row(trimmed)
        .map(|r| r.label)
        .unwrap_or("执行工具");
    let icon = appsdk_table_engine::find_rule(TOOL_PREFIX_ICON_TABLE, |rule| {
        trimmed.starts_with(rule.prefix)
    })
    .ok()
    .flatten()
    .map(|rule| rule.icon)
    .unwrap_or(IconId::ToolBash);
    (icon, label)
}

/// Renders a crisp Codex-style plump hollow `24x24` inline `<svg>` wrapped in `<span class="ha-ic">`,
/// appending a green (`var(--status-success)`) or red (`var(--status-danger)`) semantic micro-dot only when requested.
pub fn render_icon_svg(id: IconId, size_px: u16, dot: DotSemantic) -> String {
    let sz = size_px.clamp(10, 128);
    let sw = mux::mux2(sz <= 18, "2.0", "1.9");
    let row = lookup_icon_glyph(id);
    let dot_fragment = match dot.hex_color() {
        Some(hex) => format!(
            r#"<circle cx="19.5" cy="19.5" r="3.6" fill="var(--bg)" stroke="none"/><circle cx="19.5" cy="19.5" r="2.4" fill="{hex}" stroke="none"/>"#
        ),
        None => String::new(),
    };
    format!(
        r#"<span class="ha-ic" data-icon="{}"><svg width="{}" height="{}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="{}" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">{}{}</svg></span>"#,
        row.key, sz, sz, sw, row.svg_inner, dot_fragment
    )
}

/// Returns total count of registered bespoke glyphs in `HA_ICON_TABLE`.
#[cfg(test)]
pub const fn registered_icon_count() -> usize {
    HA_ICON_TABLE.len()
}

/// Validates at test/audit time that every row in `TOOL_DISPLAY_TABLE` resolves cleanly.
#[cfg(test)]
pub fn all_tool_display_bindings() -> Vec<(&'static str, IconId, &'static str)> {
    TOOL_DISPLAY_TABLE
        .iter()
        .map(|row| {
            let (ic, lbl) = resolve_tool_display_icon(row.name);
            (row.name, ic, lbl)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_strictly_neutral_hex(svg: &str, allowed_accents: &[&str]) {
        let bytes = svg.as_bytes();
        let mut idx = 0;
        while idx < bytes.len() {
            if bytes[idx] == b'#' && idx + 7 <= bytes.len() {
                let token = &svg[idx..idx + 7];
                if token[1..].chars().all(|c| c.is_ascii_hexdigit()) {
                    let lower = token.to_ascii_lowercase();
                    if !allowed_accents.contains(&lower.as_str()) {
                        let r = &lower[1..3];
                        let g = &lower[3..5];
                        let b = &lower[5..7];
                        assert!(
                            r == g && g == b,
                            "non-neutral color {lower} found in SVG: {svg}"
                        );
                    }
                    idx += 7;
                    continue;
                }
            }
            idx += 1;
        }
    }

    #[test]
    fn icon_table_has_at_least_54_unique_codex_24x24_hollow_glyphs_and_zero_blue() {
        assert!(registered_icon_count() >= 54);
        let mut seen_keys = std::collections::BTreeSet::new();
        let mut seen_ids = std::collections::HashSet::new();
        for row in HA_ICON_TABLE {
            assert!(seen_keys.insert(row.key), "duplicate icon key {}", row.key);
            assert!(seen_ids.insert(row.id), "duplicate IconId {:?}", row.id);
            assert_strictly_neutral_hex(row.svg_inner, &[]);
            assert!(!row.svg_inner.to_ascii_lowercase().contains("3b82f6"));
            let rendered = render_icon_svg(row.id, 18, DotSemantic::None);
            assert!(rendered.contains(r#"viewBox="0 0 24 24""#));
            assert!(rendered.contains(r#"stroke="currentColor""#));
        }
    }

    #[test]
    fn rendered_icons_emit_only_green_normal_or_red_abnormal_dots() {
        let mono = render_icon_svg(IconId::AppMark, 24, DotSemantic::None);
        assert_strictly_neutral_hex(&mono, &[]);
        assert!(mono.contains(r#"stroke-width="1.9""#));

        let ok = render_icon_svg(IconId::ToolBash, 18, DotSemantic::Normal);
        assert!(ok.contains(DOT_GREEN_HEX));
        assert!(ok.contains(r#"stroke-width="2.0""#));
        assert_strictly_neutral_hex(&ok, &[DOT_GREEN_HEX]);

        let err = render_icon_svg(IconId::ToolGuard, 18, DotSemantic::Abnormal);
        assert!(err.contains(DOT_RED_HEX));
        assert_strictly_neutral_hex(&err, &[DOT_RED_HEX]);
    }

    #[test]
    fn every_tool_in_ha_config_tool_display_table_has_explicit_planar_icon_binding() {
        let bindings = all_tool_display_bindings();
        assert_eq!(bindings.len(), TOOL_DISPLAY_TABLE.len());
        for (tool_name, icon, label) in bindings {
            assert!(!label.is_empty(), "empty label for {tool_name}");
            if tool_name == "read_file" {
                assert_eq!(icon, IconId::ToolRead);
            } else if tool_name == "edit_file" {
                assert_eq!(icon, IconId::ToolEdit);
            } else if tool_name == "user.present" {
                assert_eq!(icon, IconId::ToolMedia);
            } else if tool_name == "permission.request" {
                assert_eq!(icon, IconId::ToolGuard);
            }
        }
    }
}
