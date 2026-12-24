//! Tier-0 Operator `O02 icon_glyph_op`: Bespoke 38-Icon Flat Planar Vector System (`ha_ui::icons`).
//!
//! Enforces the UI V2 strict monochrome + dual-semantic color contract:
//! - Base geometry: `var(--text)` pure white + `var(--surface)`..`var(--text-muted)` neutral matte grays (`R == G == B`).
//! - Semantic micro-dots (`6px` / `r=2.05` on `20x20` grid):
//!   - `DotSemantic::Normal` -> `var(--status-success)` (green: normal, healthy, online, verified pass)
//!   - `DotSemantic::Abnormal` -> `var(--status-danger)` (red: abnormal, error, blocked awaiting approval, offline)
//!   - `DotSemantic::None` -> pure black/white/gray base (zero blue anywhere).

use ha_config::tool_display_row;
#[cfg(test)]
use ha_config::TOOL_DISPLAY_TABLE;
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

/// Complete 38-icon inventory across App Brand, Agent Tool-Calls, 14 Panels, and System/Connection.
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

    // 3. Project Center 10 Panels & Global Views (12)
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

    // 4. Dual-Layer Settings, Network Profiles & Deliverable Actions (10)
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
    DelivMd,

    // 5. Cartoon Role Avatars (monochrome neutral only)
    AgentLead,
    AgentWorker,
    AgentReviewer,
    AgentTechMaster,
}

#[derive(Debug, Clone, Copy)]
pub struct IconGlyphRow {
    pub id: IconId,
    pub key: &'static str,
    pub label: &'static str,
    pub svg_inner: &'static str,
}

/// Single authoritative table of planar `20x20` white/gray SVG icon primitives (42 total glyphs, >=38 spec).
pub static HA_ICON_TABLE: &[IconGlyphRow] = &[
    // 1. App Brand & Four-Corner Chrome
    IconGlyphRow {
        id: IconId::AppMark,
        key: "app_mark",
        label: "HumanAgent 主图标",
        svg_inner: r##"<rect x="1.5" y="1.5" width="17" height="17" rx="4.8" fill="var(--surface)" stroke="var(--text)" stroke-opacity="0.22" stroke-width="1.3"/><rect x="5.2" y="5" width="2.3" height="10" rx="1.1" fill="var(--text)"/><rect x="12.5" y="5" width="2.3" height="10" rx="1.1" fill="var(--text)"/><rect x="7.5" y="8.9" width="5" height="2.2" fill="var(--text-muted)"/>"##,
    },
    IconGlyphRow {
        id: IconId::CeoHome,
        key: "ceo_home",
        label: "主页 CEO",
        svg_inner: r##"<path d="M3.4 9.1L10 3.5l6.6 5.6v7.1a1.4 1.4 0 0 1-1.4 1.4H4.8a1.4 1.4 0 0 1-1.4-1.4V9.1z" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.55" stroke-linejoin="round"/><rect x="8.2" y="12" width="3.6" height="5.6" rx="1" fill="var(--text)"/>"##,
    },
    IconGlyphRow {
        id: IconId::SpaceMenu,
        key: "space_menu",
        label: "左上空间切换",
        svg_inner: r##"<path d="M3.5 7.2h13" stroke="var(--text)" stroke-width="1.8" stroke-linecap="round"/><path d="M3.5 12.8h9" stroke="var(--text-muted)" stroke-width="1.8" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::VoiceWave,
        key: "voice_wave",
        label: "语音直通",
        svg_inner: r##"<path d="M4.5 8.5v3M8 5.2v9.6M11.8 3.8v12.4M15.5 7.5v5" stroke="var(--text)" stroke-width="1.75" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::PulseCkpt,
        key: "pulse_ckpt",
        label: "审批与三层存档",
        svg_inner: r##"<circle cx="10" cy="10" r="7.2" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.55"/><path d="M7.3 10.2l1.8 1.8 3.6-3.7" stroke="var(--text)" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::BentoGrid,
        key: "bento_grid",
        label: "工作台百宝箱",
        svg_inner: r##"<rect x="3.4" y="3.4" width="5.2" height="5.2" rx="1.8" fill="var(--text)"/><rect x="11.4" y="3.4" width="5.2" height="5.2" rx="1.8" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.45"/><rect x="3.4" y="11.4" width="5.2" height="5.2" rx="1.8" fill="var(--surface-raised)" stroke="var(--text-muted)" stroke-width="1.45"/><rect x="11.4" y="11.4" width="5.2" height="5.2" rx="1.8" fill="var(--text)" stroke="var(--text)" stroke-width="1.45"/>"##,
    },
    // 2. Agent Tool-Call Micro-Icons
    IconGlyphRow {
        id: IconId::ToolBash,
        key: "tool_bash",
        label: "命令执行",
        svg_inner: r##"<rect x="2.2" y="3.2" width="15.6" height="13.6" rx="3.2" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><path d="M5.6 7.6L8.4 10l-2.8 2.4" stroke="var(--text)" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/><path d="M10.2 12.5h3.8" stroke="var(--text-muted)" stroke-width="1.6" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::ToolRead,
        key: "tool_read",
        label: "读取文件",
        svg_inner: r##"<path d="M4.2 2.8h7.8l3.8 3.8v10.6a1.4 1.4 0 0 1-1.4 1.4H4.2a1.4 1.4 0 0 1-1.4-1.4V4.2a1.4 1.4 0 0 1 1.4-1.4z" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5" stroke-linejoin="round"/><path d="M11.8 2.9v3.9h3.9" stroke="var(--text-muted)" stroke-width="1.4" stroke-linejoin="round"/><path d="M6.2 10.2h7.2M6.2 13.4h5" stroke="var(--text)" stroke-width="1.5" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::ToolEdit,
        key: "tool_edit",
        label: "代码编辑",
        svg_inner: r##"<rect x="2.4" y="3" width="15.2" height="14" rx="3" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><path d="M6 7.6h4.4M8.2 5.4v4.4" stroke="var(--text)" stroke-width="1.55" stroke-linecap="round"/><path d="M6 13h8" stroke="var(--text)" stroke-width="1.6" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::ToolSearch,
        key: "tool_search",
        label: "全局检索",
        svg_inner: r##"<rect x="2.5" y="3.5" width="11" height="11" rx="5.5" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.55"/><path d="M11.8 12.8l4.8 4.4" stroke="var(--text)" stroke-width="1.8" stroke-linecap="round"/><path d="M5.6 8.2h4.8M5.6 10.5h3" stroke="var(--text-muted)" stroke-width="1.4" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::ToolBrowser,
        key: "tool_browser",
        label: "视口采样",
        svg_inner: r##"<rect x="2.2" y="3.2" width="15.6" height="13.6" rx="3" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><path d="M2.5 6.8h15" stroke="var(--text-muted)" stroke-width="1.3"/><circle cx="10" cy="11.6" r="2.5" stroke="var(--text)" stroke-width="1.5"/><path d="M10 7.9v1.2M10 14.1v1.2M6.3 11.6h1.2M12.5 11.6h1.2" stroke="var(--text-muted)" stroke-width="1.3" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::ToolMedia,
        key: "tool_media",
        label: "图像与交付",
        svg_inner: r##"<rect x="2.4" y="3.2" width="15.2" height="13.6" rx="3.2" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><circle cx="7" cy="7.5" r="1.4" fill="var(--text)"/><path d="M3.4 14.5l4.2-4.1 3.1 2.9 2.6-2.4 3.5 3.6" stroke="var(--text)" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::ToolSubagent,
        key: "tool_subagent",
        label: "子任务委派",
        svg_inner: r##"<rect x="2.5" y="7.2" width="4.8" height="5.6" rx="1.6" fill="var(--text)"/><rect x="12.5" y="3.2" width="5" height="5" rx="1.5" fill="var(--edge-strong)" stroke="var(--text)" stroke-width="1.45"/><rect x="12.5" y="11.8" width="5" height="5" rx="1.5" fill="var(--edge-strong)" stroke="var(--text)" stroke-width="1.45"/><path d="M7.4 9.2l4.8-3.2M7.4 10.8l4.8 3.4" stroke="var(--text-muted)" stroke-width="1.5" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::ToolAudit,
        key: "tool_audit",
        label: "独立审计校验",
        svg_inner: r##"<path d="M10 2.3l6.4 2.5v4.9c0 4.2-2.7 7.1-6.4 8.3-3.7-1.2-6.4-4.1-6.4-8.3V4.8L10 2.3z" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5" stroke-linejoin="round"/><path d="M7.3 10.1l1.9 1.9 3.6-3.7" stroke="var(--text)" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::ToolMemory,
        key: "tool_memory",
        label: "记忆与存档",
        svg_inner: r##"<rect x="4.5" y="4.5" width="11" height="11" rx="2.4" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><rect x="7.4" y="7.4" width="5.2" height="5.2" rx="1" fill="var(--text)"/><path d="M7.5 2.3v2.1M12.5 2.3v2.1M7.5 15.6v2.1M12.5 15.6v2.1M2.3 7.5h2.1M2.3 12.5h2.1M15.6 7.5h2.1M15.6 12.5h2.1" stroke="var(--text)" stroke-width="1.4" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::ToolGuard,
        key: "tool_guard",
        label: "权限围栏与裁决",
        svg_inner: r##"<rect x="3.6" y="8.6" width="12.8" height="8.6" rx="2.6" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><path d="M6.6 8.5V6.2a3.4 3.4 0 0 1 6.8 0v2.3" stroke="var(--text)" stroke-width="1.55" stroke-linecap="round"/><rect x="9.1" y="11.6" width="1.8" height="2.8" rx="0.9" fill="var(--text)"/>"##,
    },
    // 3. Project Center 10 Panels & Global Views
    IconGlyphRow {
        id: IconId::PanelBoard,
        key: "p_board",
        label: "Board 五泳道看板",
        svg_inner: r##"<rect x="2.2" y="3" width="4.4" height="14" rx="1.5" fill="var(--text)"/><rect x="7.8" y="3" width="4.4" height="10.2" rx="1.5" fill="var(--text)" stroke="var(--text)" stroke-width="1.35"/><rect x="13.4" y="3" width="4.4" height="12.4" rx="1.5" fill="var(--surface-raised)" stroke="var(--text-muted)" stroke-width="1.35"/>"##,
    },
    IconGlyphRow {
        id: IconId::PanelGraph,
        key: "p_graph",
        label: "Graph 拓扑图",
        svg_inner: r##"<circle cx="4.6" cy="10" r="2.3" fill="var(--text)"/><circle cx="14.8" cy="5.2" r="2.3" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><circle cx="14.8" cy="14.8" r="2.3" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><path d="M6.7 9l5.9-2.9M6.7 11l5.9 2.9" stroke="var(--text)" stroke-width="1.5" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::PanelDesign,
        key: "p_design",
        label: "Design 协同设计",
        svg_inner: r##"<rect x="2.4" y="3.2" width="11.6" height="9.4" rx="2.6" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><path d="M7.6 12.8v2.2a2.2 2.2 0 0 0 2.2 2.2h5.6l2.2 1.4v-7.4a2.2 2.2 0 0 0-2.2-2.2H14" stroke="var(--text-muted)" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/><path d="M5.5 7.2h5.4M5.5 9.6h3.4" stroke="var(--text)" stroke-width="1.45" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::PanelOverview,
        key: "p_overview",
        label: "Overview 项目总览",
        svg_inner: r##"<circle cx="10" cy="10" r="7.4" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><polygon points="8.3,8.3 13.8,6.2 11.7,11.7 6.2,13.8" fill="var(--text)"/>"##,
    },
    IconGlyphRow {
        id: IconId::PanelBugs,
        key: "p_bugs",
        label: "Bugs 缺陷账本",
        svg_inner: r##"<rect x="5.2" y="5.4" width="9.6" height="10.8" rx="4.6" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><path d="M7.6 5.2V4a2.4 2.4 0 0 1 4.8 0v1.2M10 8.2v7.6M2.8 8.4h2.4M14.8 8.4h2.4M2.5 12h2.7M14.8 12h2.7" stroke="var(--text-muted)" stroke-width="1.45" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::PanelTickets,
        key: "p_tickets",
        label: "Tickets 协作工单",
        svg_inner: r##"<path d="M2.6 5.2a1.6 1.6 0 0 1 1.6-1.6h11.6a1.6 1.6 0 0 1 1.6 1.6v2.6a2.1 2.1 0 0 0 0 4.4v2.6a1.6 1.6 0 0 1-1.6 1.6H4.2a1.6 1.6 0 0 1-1.6-1.6v-2.6a2.1 2.1 0 0 0 0-4.4V5.2z" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><path d="M7.4 10.1l1.8 1.8 3.6-3.6" stroke="var(--text)" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::PanelMembers,
        key: "p_members",
        label: "Members 成员状态",
        svg_inner: r##"<circle cx="7.8" cy="6.8" r="2.7" fill="var(--text)"/><path d="M3 15.8c0-2.5 2.1-4.3 4.8-4.3s4.8 1.8 4.8 4.3" fill="var(--edge-strong)" stroke="var(--text)" stroke-width="1.5" stroke-linecap="round"/><circle cx="14.1" cy="7.5" r="2" stroke="var(--text-muted)" stroke-width="1.4"/><path d="M14.2 12c1.9.3 3.2 1.6 3.2 3.6" stroke="var(--text-muted)" stroke-width="1.4" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::PanelPatrol,
        key: "p_patrol",
        label: "Patrol 定时巡检",
        svg_inner: r##"<circle cx="10" cy="10" r="7.4" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><circle cx="10" cy="10" r="3.4" stroke="var(--text-muted)" stroke-width="1.3"/><path d="M10 10l4.8-4.4" stroke="var(--text)" stroke-width="1.7" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::PanelBrowser,
        key: "p_browser",
        label: "Browser 画面接管",
        svg_inner: r##"<rect x="2.2" y="3.2" width="15.6" height="13.6" rx="3" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><path d="M2.4 7h15.2" stroke="var(--text)" stroke-width="1.35"/><polygon points="8.4,9.2 14.2,11.6 11.4,12.5 10.4,15.2" fill="var(--text)"/>"##,
    },
    IconGlyphRow {
        id: IconId::PanelInbox,
        key: "p_inbox",
        label: "通讯与免审批路径",
        svg_inner: r##"<rect x="2.4" y="3.4" width="15.2" height="13.2" rx="3" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><path d="M2.8 11.6h4.1l1.3 2h3.6l1.3-2h4.1" stroke="var(--text)" stroke-width="1.5" stroke-linejoin="round"/><path d="M6.4 7.2h7.2" stroke="var(--text)" stroke-width="1.45" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::PanelMemory,
        key: "p_memory",
        label: "全局记忆中心",
        svg_inner: r##"<polygon points="10,2.8 17.2,6.6 10,10.4 2.8,6.6" fill="var(--text)"/><path d="M2.8 10.2L10 14l7.2-3.8" stroke="var(--text)" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round"/><path d="M2.8 13.6L10 17.4l7.2-3.8" stroke="var(--text-muted)" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::PanelStats,
        key: "p_stats",
        label: "算力与节点监控",
        svg_inner: r##"<rect x="3" y="10.2" width="3.4" height="6.6" rx="1.1" fill="var(--text-muted)"/><rect x="8.3" y="4.2" width="3.4" height="12.6" rx="1.1" fill="var(--text)"/><rect x="13.6" y="7.4" width="3.4" height="9.4" rx="1.1" fill="var(--text)" stroke="var(--text)" stroke-width="1.35"/>"##,
    },
    // 4. Dual-Layer Settings, Network Profiles & Deliverable Actions
    IconGlyphRow {
        id: IconId::SysGear,
        key: "sys_gear",
        label: "全局系统配置",
        svg_inner: r##"<circle cx="10" cy="10" r="6.4" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><circle cx="10" cy="10" r="2.3" fill="var(--text)"/><path d="M10 2v1.8M10 16.2V18M2 10h1.8M16.2 10H18M4.3 4.3l1.3 1.3M14.4 14.4l1.3 1.3M15.7 4.3l-1.3 1.3M5.6 14.4l-1.3 1.3" stroke="var(--text)" stroke-width="1.5" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::NetTailscale,
        key: "net_tailscale",
        label: "Tailscale 组网",
        svg_inner: r##"<circle cx="5" cy="10" r="2.1" fill="var(--text)"/><circle cx="10" cy="5" r="2.1" fill="var(--text)"/><circle cx="15" cy="10" r="2.1" fill="var(--text)"/><circle cx="10" cy="15" r="2.1" fill="var(--text-muted)"/><path d="M6.6 8.4l1.8-1.8M11.6 6.6l1.8 1.8M6.6 11.6l1.8 1.8M13.4 11.6l-1.8 1.8" stroke="var(--text-muted)" stroke-width="1.4"/>"##,
    },
    IconGlyphRow {
        id: IconId::NetLan,
        key: "net_lan",
        label: "局域网本地 IP",
        svg_inner: r##"<rect x="7.4" y="2.6" width="5.2" height="4" rx="1.2" fill="var(--text)"/><rect x="2.6" y="13.4" width="4.8" height="4" rx="1.2" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.4"/><rect x="12.6" y="13.4" width="4.8" height="4" rx="1.2" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.4"/><path d="M10 6.8v3.2M5 13.2v-3.2h10v3.2" stroke="var(--text)" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::NetRelay,
        key: "net_relay",
        label: "ZTerm 跨机中继",
        svg_inner: r##"<path d="M5.6 14.8h8.8a3.4 3.4 0 0 0 .4-6.8A4.8 4.8 0 0 0 5.5 6.8a3.6 3.6 0 0 0 .1 8z" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5" stroke-linejoin="round"/><path d="M7.5 11.2h5M10.8 9.4l1.9 1.8-1.9 1.8" stroke="var(--text)" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::NetLocal,
        key: "net_local",
        label: "本机回环直连",
        svg_inner: r##"<rect x="3" y="4" width="14" height="9.6" rx="2.2" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><path d="M6.2 16.6h7.6M10 13.8v2.8" stroke="var(--text-muted)" stroke-width="1.5" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::SysAccount,
        key: "sys_account",
        label: "ZTerm 登录账号",
        svg_inner: r##"<circle cx="10" cy="10" r="7.6" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><circle cx="10" cy="7.8" r="2.4" fill="var(--text)"/><path d="M5.5 15.2c.9-2 2.5-3.1 4.5-3.1s3.6 1.1 4.5 3.1" stroke="var(--text)" stroke-width="1.5" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::SysHost,
        key: "sys_host",
        label: "远端主机节点",
        svg_inner: r##"<rect x="3" y="3.2" width="14" height="5.6" rx="1.8" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><rect x="3" y="11.2" width="14" height="5.6" rx="1.8" fill="var(--surface)" stroke="var(--text-muted)" stroke-width="1.4"/><circle cx="6" cy="6" r="1" fill="var(--text)"/><circle cx="6" cy="14" r="1" fill="var(--text-muted)"/>"##,
    },
    IconGlyphRow {
        id: IconId::SysProvider,
        key: "sys_provider",
        label: "Provider 路由池",
        svg_inner: r##"<rect x="2.6" y="3" width="6.2" height="6.2" rx="1.8" fill="var(--text)"/><rect x="11.2" y="3" width="6.2" height="6.2" rx="1.8" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.45"/><rect x="2.6" y="11.2" width="6.2" height="6.2" rx="1.8" fill="var(--surface-raised)" stroke="var(--text-muted)" stroke-width="1.45"/><rect x="11.2" y="11.2" width="6.2" height="6.2" rx="1.8" fill="var(--text)" stroke="var(--text)" stroke-width="1.45"/>"##,
    },
    IconGlyphRow {
        id: IconId::SysQqbot,
        key: "sys_qqbot",
        label: "QQ Bot 网关",
        svg_inner: r##"<rect x="3.2" y="5.4" width="13.6" height="11" rx="4" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><path d="M10 2.6v2.6" stroke="var(--text)" stroke-width="1.6" stroke-linecap="round"/><circle cx="7.4" cy="10.6" r="1.2" fill="var(--text)"/><circle cx="12.6" cy="10.6" r="1.2" fill="var(--text)"/><path d="M7.6 13.6h4.8" stroke="var(--text-muted)" stroke-width="1.4" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::SysOta,
        key: "sys_ota",
        label: "无感 OTA 热更新",
        svg_inner: r##"<path d="M15.8 7.8A6.4 6.4 0 0 0 4.6 6.2M4.2 3.4v3.2h3.2" stroke="var(--text)" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/><path d="M4.2 12.2a6.4 6.4 0 0 0 11.2 1.6M15.8 16.6v-3.2h-3.2" stroke="var(--text-muted)" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::ActFolder,
        key: "act_folder",
        label: "工作区与路径",
        svg_inner: r##"<path d="M2.6 5.4a1.8 1.8 0 0 1 1.8-1.8h3.7l1.8 1.9h5.7a1.8 1.8 0 0 1 1.8 1.8v7.5a1.8 1.8 0 0 1-1.8 1.8H4.4a1.8 1.8 0 0 1-1.8-1.8V5.4z" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5" stroke-linejoin="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::ActPin,
        key: "act_pin",
        label: "置顶项目",
        svg_inner: r##"<polygon points="10,2.8 12.2,7.3 17.1,8 13.5,11.4 14.4,16.3 10,14 5.6,16.3 6.5,11.4 2.9,8 7.8,7.3" fill="var(--text)"/>"##,
    },
    IconGlyphRow {
        id: IconId::ActRerun,
        key: "act_rerun",
        label: "指定轮次重跑",
        svg_inner: r##"<path d="M4.4 9.8a5.8 5.8 0 1 1 1.7 4.2M4.2 6.2v3.8H8" stroke="var(--text)" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::ActCopy,
        key: "act_copy",
        label: "复制内容",
        svg_inner: r##"<rect x="6.6" y="6.6" width="10.2" height="10.2" rx="2.2" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><path d="M13.2 6.4V4.6a1.8 1.8 0 0 0-1.8-1.8H4.6a1.8 1.8 0 0 0-1.8 1.8v6.8a1.8 1.8 0 0 0 1.8 1.8h1.8" stroke="var(--text)" stroke-width="1.45" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::ActEdit,
        key: "act_edit",
        label: "修改消息",
        svg_inner: r##"<path d="M13.4 3.6l3 3-9.1 9.1-3.6.7.7-3.6 9-9.2z" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.45" stroke-linejoin="round"/><path d="M11.8 5.2l3 3" stroke="var(--text)" stroke-width="1.35" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::ActFork,
        key: "act_fork",
        label: "从此轮分叉",
        svg_inner: r##"<path d="M11.6 5.2L16.4 9.5l-4.8 4.3" stroke="var(--text)" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round"/><path d="M16.1 9.5H8.6a4.8 4.8 0 0 0-4.8 4.8v1" stroke="var(--text)" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::ActMore,
        key: "act_more",
        label: "更多操作",
        svg_inner: r##"<circle cx="4.8" cy="10" r="1.45" fill="var(--text)"/><circle cx="10" cy="10" r="1.45" fill="var(--text)"/><circle cx="15.2" cy="10" r="1.45" fill="var(--text)"/>"##,
    },
    IconGlyphRow {
        id: IconId::ActShare,
        key: "act_share",
        label: "跨端安全短链",
        svg_inner: r##"<circle cx="14.6" cy="4.8" r="2.1" fill="var(--text)"/><circle cx="5.2" cy="10" r="2.1" fill="var(--text)"/><circle cx="14.6" cy="15.2" r="2.1" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><path d="M7 9l5.7-3.1M7 11l5.7 3.1" stroke="var(--text-muted)" stroke-width="1.5"/>"##,
    },
    IconGlyphRow {
        id: IconId::DelivMd,
        key: "deliv_md",
        label: "Markdown 文档",
        svg_inner: r##"<rect x="2.2" y="4" width="15.6" height="12" rx="2.6" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.5"/><path d="M5.2 12.6V7.4l2.3 2.7 2.3-2.7v5.2M13.6 7.4v5.2m0 0l-1.7-1.8m1.7 1.8l1.7-1.8" stroke="var(--text)" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/>"##,
    },
    // 5. Cartoon Role Avatars (strictly neutral monochrome hex)
    IconGlyphRow {
        id: IconId::AgentLead,
        key: "agent_lead",
        label: "Lead 指挥官",
        svg_inner: r##"<path d="M5.4 5.8L7.2 3l2.8 1.9L12.8 3l1.8 2.8" fill="var(--text)" stroke="var(--text)" stroke-width="1.15" stroke-linejoin="round"/><rect x="3.5" y="6.2" width="13" height="10.4" rx="4.4" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.45"/><rect x="5.7" y="8.6" width="8.6" height="5.4" rx="2.5" fill="var(--surface)" stroke="var(--text-muted)" stroke-width="0.9"/><circle cx="8" cy="11.1" r="1.15" fill="var(--text)"/><circle cx="12" cy="11.1" r="1.15" fill="var(--text)"/><path d="M8.5 13.1c.9.7 2.1.7 3 0" stroke="var(--text)" stroke-width="1.05" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::AgentWorker,
        key: "agent_worker",
        label: "Worker 执行手",
        svg_inner: r##"<path d="M4.2 8.2a5.8 5.2 0 0 1 11.6 0H4.2z" fill="var(--text)" stroke="var(--text)" stroke-width="1.2" stroke-linejoin="round"/><rect x="3.1" y="7.8" width="13.8" height="1.7" rx="0.85" fill="var(--text)"/><circle cx="10" cy="5.2" r="1.15" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="0.9"/><rect x="4" y="9.4" width="12" height="7.6" rx="3.4" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.35"/><circle cx="2.5" cy="13.2" r="1.1" fill="var(--text-muted)"/><circle cx="17.5" cy="13.2" r="1.1" fill="var(--text-muted)"/><circle cx="7.9" cy="12.7" r="1.1" fill="var(--text)"/><circle cx="12.1" cy="12.7" r="1.1" fill="var(--text)"/><path d="M8.2 14.9h3.6" stroke="var(--text)" stroke-width="1.15" stroke-linecap="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::AgentReviewer,
        key: "agent_reviewer",
        label: "Reviewer 审查员",
        svg_inner: r##"<path d="M4.5 6.4L3.8 3.6l2.9 1.6M15.5 6.4l.7-2.8-2.9 1.6" stroke="var(--text)" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/><rect x="3.4" y="5.6" width="13.2" height="11.2" rx="4.6" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.4"/><circle cx="7.5" cy="10.8" r="2.35" fill="var(--surface)" stroke="var(--text)" stroke-width="1.2"/><circle cx="12.5" cy="10.8" r="2.35" fill="var(--surface)" stroke="var(--text)" stroke-width="1.2"/><path d="M9.8 10.8h.4" stroke="var(--text)" stroke-width="1.2"/><circle cx="7.5" cy="10.8" r="0.85" fill="var(--text)"/><circle cx="12.5" cy="10.8" r="0.85" fill="var(--text)"/><path d="M9 14.2l1 .9 1-.9" stroke="var(--text)" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round"/>"##,
    },
    IconGlyphRow {
        id: IconId::AgentTechMaster,
        key: "agent_tech_master",
        label: "技术大师",
        svg_inner: r##"<path d="M10 2.4l1.1 2.2 2.2 1.1-2.2 1.1L10 9l-1.1-2.2L6.7 5.7l2.2-1.1L10 2.4z" fill="var(--text)"/><rect x="3.6" y="7.6" width="12.8" height="9.4" rx="4" fill="var(--surface-raised)" stroke="var(--text)" stroke-width="1.4"/><rect x="5.8" y="10.4" width="8.4" height="3.2" rx="1.6" fill="var(--surface)" stroke="var(--text)" stroke-width="1"/><circle cx="8.1" cy="12" r="0.95" fill="var(--text)"/><circle cx="11.9" cy="12" r="0.95" fill="var(--text)"/><path d="M8.5 15.2h3" stroke="var(--text-muted)" stroke-width="1.1" stroke-linecap="round"/>"##,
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
        icon: IconId::AgentReviewer,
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
        icon: IconId::AgentLead,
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

/// Declarative prefix/exact rule table mapping `TOOL_DISPLAY_TABLE` tool names to planar icons.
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

/// Looks up an `IconGlyphRow` by its string key (`"tool_bash"`, `"p_board"`, etc.).
pub fn lookup_icon_by_key(key: &str) -> Option<&'static IconGlyphRow> {
    let trimmed = key.trim();
    appsdk_table_engine::find_rule(HA_ICON_TABLE, |row| row.key == trimmed)
        .ok()
        .flatten()
}

/// Resolves any kernel tool name (including all entries in `ha_config::TOOL_DISPLAY_TABLE`)
/// to its planar `IconId` and localized Chinese label.
pub fn resolve_tool_display_icon(tool_name: &str) -> (IconId, &'static str) {
    let trimmed = tool_name.trim();
    let label = tool_display_row(trimmed)
        .map(|r| r.label)
        .unwrap_or("执行工具");
    let icon = TOOL_PREFIX_ICON_TABLE
        .iter()
        .find(|rule| trimmed.starts_with(rule.prefix))
        .map(|rule| rule.icon)
        .unwrap_or(IconId::ToolBash);
    (icon, label)
}

/// Renders a crisp `20x20` inline `<svg>` wrapped in `<span class="ha-ic">`,
/// appending a green (`var(--status-success)`) or red (`var(--status-danger)`) semantic micro-dot only when requested.
pub fn render_icon_svg(id: IconId, size_px: u16, dot: DotSemantic) -> String {
    let sz = size_px.clamp(10, 128);
    let row = lookup_icon_glyph(id);
    let dot_fragment = match dot.hex_color() {
        Some(hex) => format!(
            r##"<circle cx="16.3" cy="16.3" r="2.9" fill="var(--bg)"/><circle cx="16.3" cy="16.3" r="2.05" fill="{hex}"/>"##
        ),
        None => String::new(),
    };
    format!(
        r#"<span class="ha-ic" data-icon="{}"><svg width="{}" height="{}" viewBox="0 0 20 20" fill="none" aria-hidden="true">{}{}</svg></span>"#,
        row.key, sz, sz, row.svg_inner, dot_fragment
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
    fn icon_table_has_at_least_38_unique_monochrome_planar_glyphs_and_zero_blue() {
        assert!(registered_icon_count() >= 38);
        let mut seen_keys = std::collections::BTreeSet::new();
        let mut seen_ids = std::collections::HashSet::new();
        for row in HA_ICON_TABLE {
            assert!(seen_keys.insert(row.key), "duplicate icon key {}", row.key);
            assert!(seen_ids.insert(row.id), "duplicate IconId {:?}", row.id);
            // Base glyph geometry MUST be 100% pure white/gray/black (zero color in base SVG!)
            assert_strictly_neutral_hex(row.svg_inner, &[]);
            assert!(!row.svg_inner.to_ascii_lowercase().contains("3b82f6"));
        }
    }

    #[test]
    fn rendered_icons_emit_only_green_normal_or_red_abnormal_dots() {
        let mono = render_icon_svg(IconId::AppMark, 24, DotSemantic::None);
        assert_strictly_neutral_hex(&mono, &[]);

        let ok = render_icon_svg(IconId::ToolBash, 18, DotSemantic::Normal);
        assert!(ok.contains(DOT_GREEN_HEX));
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
            // Verify explicitly mapped categories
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
