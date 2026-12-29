//! Tier-0 Operator `O12 typed_chip_pipe_op`: Shared L0 UI Atomic Chips, Cold Policy Table & Route Table.
//!
//! Provides the shared `L0` UI atomic primitives (`ui_l0_view_guard`, `ui_l0_dom_projection`) with
//! compile-time `<= 64B` hot-port size lock and typed cold policy table (`UiV2ChipPolicyTable`),
//! wired into all `L1` Shared Micro-Chips and 7 `L2` Composite Surface Circuits (`C1`..`C7`),
//! plus the authoritative `UI_V2_ROUTE_TABLE` evaluated via `appsdk_table_engine`.

use crate::ops::drawer_sheet_op::{DrawerKind, SettingsLayer};
use serde::{Deserialize, Serialize};

/// Cold policy table injected into every UI V2 `L0`, `L1`, and `L2` chip (`&UiV2ChipPolicyTable`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiV2ChipPolicyTable {
    pub forbid_blue_hex: bool,
    pub max_bento_columns: u8,
    pub default_icon_px: u16,
}

pub const UI_V2_CHIP_POLICY_TABLE: UiV2ChipPolicyTable = UiV2ChipPolicyTable {
    forbid_blue_hex: true,
    max_bento_columns: 2,
    default_icon_px: 18,
};

/// Shared `L0` UI Atomic Trait 1: View-model input guard & normalization (`<= 64B` compact port).
pub trait UiL0ViewGuard<C>: Sized {
    type Output;
    const PORT_SIZE_OK: () = assert!(std::mem::size_of::<Self>() <= 64);
    fn guard(cold: &C, req: Self) -> Result<Self::Output, String>;
}

/// Registered `L0` chip `ui_l0_view_guard` (reused across all 17 `L1` + `L2` UI circuits).
pub fn ui_l0_view_guard<C, R: UiL0ViewGuard<C>>(cold: &C, req: R) -> Result<R::Output, String> {
    let () = R::PORT_SIZE_OK;
    R::guard(cold, req)
}

/// Shared `L0` UI Atomic Trait 2: Pure HTML/DOM fragment projection (`Effect::Pure`).
pub trait UiL0DomProjection<C>: Sized {
    type Output;
    fn project(cold: &C, req: Self) -> Result<Self::Output, String>;
}

/// Registered `L0` chip `ui_l0_dom_projection` (reused across all 17 `L1` + `L2` UI circuits).
pub fn ui_l0_dom_projection<C, R: UiL0DomProjection<C>>(
    cold: &C,
    req: R,
) -> Result<R::Output, String> {
    R::project(cold, req)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrimaryScene {
    /// Default Home (`global:ceo`).
    #[default]
    CeoOriginHome,
    /// Project interactive main session (`<project>:explicit`).
    ProjectExplicitSession,
    /// Read-only subagent / Auditor / Implicit journal observation view.
    ImplicitReadonlyDrill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteTarget {
    Scene(PrimaryScene),
    LeftSpaceIndex,
    Drawer {
        kind: DrawerKind,
        panel_tab: &'static str,
    },
    Settings(SettingsLayer),
}

#[derive(Debug, Clone, Copy)]
pub struct UiRouteRow {
    pub action_key: &'static str,
    pub target: RouteTarget,
    pub description: &'static str,
}

/// Single authoritative UI V2 spatial navigation table.
pub const UI_V2_ROUTE_TABLE: &[UiRouteRow] = &[
    UiRouteRow { action_key: "nav.home_ceo", target: RouteTarget::Scene(PrimaryScene::CeoOriginHome), description: "回到默认主页 CEO 全局总控会话", },
    UiRouteRow { action_key: "nav.left_spaces", target: RouteTarget::LeftSpaceIndex, description: "折叠或展开左侧项目与工作空间导航栏", },
    UiRouteRow { action_key: "nav.project_explicit", target: RouteTarget::Scene(PrimaryScene::ProjectExplicitSession), description: "切入选中项目的交互 Agent 主会话", },
    UiRouteRow { action_key: "nav.implicit_drill", target: RouteTarget::Scene(PrimaryScene::ImplicitReadonlyDrill), description: "下钻查看隐式 / Auditor 只读工具轨迹", },
    UiRouteRow {
        action_key: "nav.ceo_pulse",
        target: RouteTarget::Drawer {
            kind: DrawerKind::CeoPulseApprovals,
            panel_tab: "",
        },
        description: "拉出审批收件箱与上下文检查点抽屉",
    },
    UiRouteRow {
        action_key: "nav.drawer.global_workers",
        target: RouteTarget::Drawer {
            kind: DrawerKind::GlobalWorkers,
            panel_tab: "",
        },
        description: "拉出全局 Workers 分布抽屉",
    },
    UiRouteRow {
        action_key: "nav.drawer.context",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ContextLayers,
            panel_tab: "",
        },
        description: "拉出上下文分层占用与三层存档树抽屉",
    },
    UiRouteRow {
        action_key: "nav.drawer.model_picker",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ModelPicker,
            panel_tab: "",
        },
        description: "拉出当前会话 Provider 与模型路由选择器",
    },
    UiRouteRow {
        action_key: "nav.drawer.mcp_picker",
        target: RouteTarget::Drawer {
            kind: DrawerKind::McpPicker,
            panel_tab: "",
        },
        description: "拉出本次命令按需 MCP 插件选择器",
    },
    UiRouteRow {
        action_key: "nav.drawer.paths",
        target: RouteTarget::Drawer {
            kind: DrawerKind::AllowedPaths,
            panel_tab: "",
        },
        description: "拉出当前会话与项目预授权目录管理",
    },
    UiRouteRow {
        action_key: "nav.composer_inject",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ComposerInject,
            panel_tab: "",
        },
        description: "拉出多模态附件、授权目录与模型上下文抽屉",
    },
    UiRouteRow {
        action_key: "nav.bento_hub",
        target: RouteTarget::Drawer {
            kind: DrawerKind::BentoHub,
            panel_tab: "",
        },
        description: "拉出更多视图导航面板",
    },
    UiRouteRow {
        action_key: "nav.panel.board",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "board",
        },
        description: "打开 Board",
    },
    UiRouteRow {
        action_key: "nav.panel.graph",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "graph",
        },
        description: "打开项目 Graph 拓扑与调用链",
    },
    UiRouteRow {
        action_key: "nav.panel.design",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "design",
        },
        description: "打开项目 Design 多模型协同设计",
    },
    UiRouteRow {
        action_key: "nav.panel.bugs",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "bugs",
        },
        description: "打开 Bugs 自动审计与空闲派发账本",
    },
    UiRouteRow {
        action_key: "nav.panel.tickets",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "tickets",
        },
        description: "打开工单",
    },
    UiRouteRow {
        action_key: "nav.panel.history",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "history",
        },
        description: "打开任务历史",
    },
    UiRouteRow {
        action_key: "nav.panel.overview",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "overview",
        },
        description: "打开项目或全局总览",
    },
    UiRouteRow {
        action_key: "nav.panel.members",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "members",
        },
        description: "打开 Members 项目成员与会话入口",
    },
    UiRouteRow {
        action_key: "nav.panel.patrol",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "patrol",
        },
        description: "打开 Patrol 巡检任务与事件流",
    },
    UiRouteRow {
        action_key: "nav.panel.browser",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "browser",
        },
        description: "打开浏览器",
    },
    UiRouteRow {
        action_key: "nav.panel.memory",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "memory",
        },
        description: "打开 Memory 记忆候选审核与长期记忆列表",
    },
    UiRouteRow {
        action_key: "nav.panel.stats",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "stats",
        },
        description: "打开监控与用量统计（Token 与 Provider 探活）",
    },
    UiRouteRow {
        action_key: "nav.panel.nodes",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "nodes",
        },
        description: "打开远程节点监控与低功耗控制",
    },
    UiRouteRow {
        action_key: "nav.panel.inbox",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "inbox",
        },
        description: "打开访问与目录",
    },
    UiRouteRow {
        action_key: "nav.panel.workspaces",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "workspaces",
        },
        description: "打开工作空间管理与注册入口",
    },
    UiRouteRow {
        action_key: "nav.mobile_exec",
        target: RouteTarget::Drawer {
            kind: DrawerKind::MobileExec,
            panel_tab: "",
        },
        description: "拉出手机端控制与执行抽屉（屏幕 / 沙箱 / 浏览器）",
    },
    UiRouteRow { action_key: "nav.settings.client", target: RouteTarget::Settings(SettingsLayer::ClientConnectionAndAccount), description: "打开第 1 层：App 端连接地址与登录账号", },
    UiRouteRow { action_key: "nav.settings.server", target: RouteTarget::Settings(SettingsLayer::RemoteServerAndProviders), description: "打开第 2 层：远端服务器 Provider 池、QQ Bot、权限与无感 OTA", },
];

/// Resolves an action key from `UI_V2_ROUTE_TABLE` via `appsdk_table_engine`.
pub fn resolve_ui_v2_route(action_key: &str) -> Option<&'static UiRouteRow> {
    let trimmed = action_key.trim();
    appsdk_table_engine::find_rule(UI_V2_ROUTE_TABLE, |r| r.action_key == trimmed)
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy)]
    struct TrimReq<'a>(&'a str);
    impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for TrimReq<'a> {
        type Output = &'a str;
        fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
            let t = req.0.trim();
            if t.is_empty() {
                Err("empty".into())
            } else {
                Ok(t)
            }
        }
    }

    #[test]
    fn executes_l0_view_guard_with_port_size_lock_and_resolves_routes() {
        let out = ui_l0_view_guard(&UI_V2_CHIP_POLICY_TABLE, TrimReq("  humanagent  ")).unwrap();
        assert_eq!(out, "humanagent");
        assert!(ui_l0_view_guard(&UI_V2_CHIP_POLICY_TABLE, TrimReq("   ")).is_err());

        let r_home = resolve_ui_v2_route("nav.home_ceo").unwrap();
        assert_eq!(
            r_home.target,
            RouteTarget::Scene(PrimaryScene::CeoOriginHome)
        );
        let r_client = resolve_ui_v2_route("nav.settings.client").unwrap();
        assert_eq!(
            r_client.target,
            RouteTarget::Settings(SettingsLayer::ClientConnectionAndAccount)
        );
        let r_hist = resolve_ui_v2_route("nav.panel.history").unwrap();
        assert_eq!(
            r_hist.target,
            RouteTarget::Drawer {
                kind: DrawerKind::ProjectOrGlobalPanel,
                panel_tab: "history",
            }
        );
        let r_nodes = resolve_ui_v2_route("nav.panel.nodes").unwrap();
        assert_eq!(
            r_nodes.target,
            RouteTarget::Drawer {
                kind: DrawerKind::ProjectOrGlobalPanel,
                panel_tab: "nodes",
            }
        );
        let r_ws = resolve_ui_v2_route("nav.panel.workspaces").unwrap();
        assert_eq!(
            r_ws.target,
            RouteTarget::Drawer {
                kind: DrawerKind::ProjectOrGlobalPanel,
                panel_tab: "workspaces",
            }
        );
        let r_mexec = resolve_ui_v2_route("nav.mobile_exec").unwrap();
        assert_eq!(
            r_mexec.target,
            RouteTarget::Drawer {
                kind: DrawerKind::MobileExec,
                panel_tab: "",
            }
        );
    }
}
