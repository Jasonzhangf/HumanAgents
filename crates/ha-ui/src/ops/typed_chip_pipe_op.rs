//! Tier-0 Operator `O12 typed_chip_pipe_op`: Compile-Time Typed UI Chip Combinator & Route Table.
//!
//! Upgrades the 17-line runtime `docs/ui/operators/typed-chip.js` and 1,494-line `ui-route-table.js`
//! into compile-time type-checked Rust chip steps (`UiChipStep<In, Out>`) and a single conflict-free
//! `UI_V2_ROUTE_TABLE` evaluated via `appsdk_table_engine`.

use crate::ops::drawer_sheet_op::{DrawerKind, SettingsLayer};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChipEffect {
    Pure,
    DomPatch,
    HttpOp,
    NativeBridge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChipMeta {
    pub id: &'static str,
    pub in_port: &'static str,
    pub out_port: &'static str,
    pub effect: ChipEffect,
}

/// Zero-cost typed chip step (`In -> Result<Out, String>`) with static netlist metadata.
pub struct UiChipStep<In, Out> {
    pub meta: ChipMeta,
    step_fn: fn(In) -> Result<Out, String>,
}

impl<In, Out> Copy for UiChipStep<In, Out> {}
impl<In, Out> Clone for UiChipStep<In, Out> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<In, Out> UiChipStep<In, Out> {
    pub const fn new(
        id: &'static str,
        in_port: &'static str,
        out_port: &'static str,
        effect: ChipEffect,
        step_fn: fn(In) -> Result<Out, String>,
    ) -> Self {
        Self {
            meta: ChipMeta {
                id,
                in_port,
                out_port,
                effect,
            },
            step_fn,
        }
    }

    pub fn run(&self, input: In) -> Result<Out, String> {
        (self.step_fn)(input)
    }
}

/// Compile-time port-checked 2-stage micro-chip composition (`In -> Mid -> Out`).
pub struct UiCircuit2<In, Mid, Out> {
    pub circuit_id: &'static str,
    pub first: UiChipStep<In, Mid>,
    pub second: UiChipStep<Mid, Out>,
}

impl<In, Mid, Out> UiCircuit2<In, Mid, Out> {
    pub const fn bind(
        circuit_id: &'static str,
        first: UiChipStep<In, Mid>,
        second: UiChipStep<Mid, Out>,
    ) -> Self {
        Self {
            circuit_id,
            first,
            second,
        }
    }

    pub fn execute(&self, input: In) -> Result<Out, String> {
        if self.first.meta.out_port != self.second.meta.in_port {
            return Err(format!(
                "circuit `{}` port mismatch: `{}` != `{}`",
                self.circuit_id, self.first.meta.out_port, self.second.meta.in_port
            ));
        }
        let mid = self.first.run(input)?;
        self.second.run(mid)
    }

    pub fn trace_meta(&self) -> [ChipMeta; 2] {
        [self.first.meta, self.second.meta]
    }
}

/// Compile-time port-checked 3-stage composite chip pipeline (`In -> M1 -> M2 -> Out`).
pub struct UiCircuit3<In, M1, M2, Out> {
    pub circuit_id: &'static str,
    pub first: UiChipStep<In, M1>,
    pub second: UiChipStep<M1, M2>,
    pub third: UiChipStep<M2, Out>,
}

impl<In, M1, M2, Out> UiCircuit3<In, M1, M2, Out> {
    pub const fn bind(
        circuit_id: &'static str,
        first: UiChipStep<In, M1>,
        second: UiChipStep<M1, M2>,
        third: UiChipStep<M2, Out>,
    ) -> Self {
        Self {
            circuit_id,
            first,
            second,
            third,
        }
    }

    pub fn execute(&self, input: In) -> Result<Out, String> {
        if self.first.meta.out_port != self.second.meta.in_port
            || self.second.meta.out_port != self.third.meta.in_port
        {
            return Err(format!("circuit `{}` port mismatch", self.circuit_id));
        }
        let m1 = self.first.run(input)?;
        let m2 = self.second.run(m1)?;
        self.third.run(m2)
    }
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

/// Single authoritative UI V2 spatial navigation table (`@table:ui_v2_routes`).
pub const UI_V2_ROUTE_TABLE: &[UiRouteRow] = &[
    UiRouteRow {
        action_key: "nav.home_ceo",
        target: RouteTarget::Scene(PrimaryScene::CeoOriginHome),
        description: "回到默认主页 CEO 全局总控会话",
    },
    UiRouteRow {
        action_key: "nav.left_spaces",
        target: RouteTarget::LeftSpaceIndex,
        description: "左上角（=）唤起跨机项目切换与全局急停层",
    },
    UiRouteRow {
        action_key: "nav.project_explicit",
        target: RouteTarget::Scene(PrimaryScene::ProjectExplicitSession),
        description: "切入选中项目的交互 Agent 主会话",
    },
    UiRouteRow {
        action_key: "nav.implicit_drill",
        target: RouteTarget::Scene(PrimaryScene::ImplicitReadonlyDrill),
        description: "下钻查看隐式 / Auditor 只读工具轨迹",
    },
    UiRouteRow {
        action_key: "nav.ceo_pulse",
        target: RouteTarget::Drawer {
            kind: DrawerKind::CeoPulseApprovals,
            panel_tab: "",
        },
        description: "右上角 CEO 状态胶囊拉出批量审批收件箱与三层存档树",
    },
    UiRouteRow {
        action_key: "nav.composer_inject",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ComposerInject,
            panel_tab: "",
        },
        description: "左下角（+）拉出图片直传、授权目录、Provider->Model 与上下文环",
    },
    UiRouteRow {
        action_key: "nav.bento_hub",
        target: RouteTarget::Drawer {
            kind: DrawerKind::BentoHub,
            panel_tab: "",
        },
        description: "右下角四圆点拉出当前空间百宝箱（CEO 全局面板或项目 10 面板）",
    },
    UiRouteRow {
        action_key: "nav.panel.board",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "board",
        },
        description: "下方抽屉打开项目 Board 五泳道看板",
    },
    UiRouteRow {
        action_key: "nav.panel.graph",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "graph",
        },
        description: "下方抽屉打开项目 Graph 拓扑与调用链",
    },
    UiRouteRow {
        action_key: "nav.panel.design",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "design",
        },
        description: "下方抽屉打开项目 Design 多模型协同设计",
    },
    UiRouteRow {
        action_key: "nav.panel.bugs",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "bugs",
        },
        description: "下方抽屉打开 Bugs 自动审计与空闲派发账本",
    },
    UiRouteRow {
        action_key: "nav.panel.tickets",
        target: RouteTarget::Drawer {
            kind: DrawerKind::ProjectOrGlobalPanel,
            panel_tab: "tickets",
        },
        description: "下方抽屉打开 Tickets 协作工单与 ReviewReceipt 留痕",
    },
    UiRouteRow {
        action_key: "nav.settings.client",
        target: RouteTarget::Settings(SettingsLayer::ClientConnectionAndAccount),
        description: "右上角 ⚙ 打开第 1 层：App 端连接地址（Tailscale/局域网 IP/Token）与登录账号",
    },
    UiRouteRow {
        action_key: "nav.settings.server",
        target: RouteTarget::Settings(SettingsLayer::RemoteServerAndProviders),
        description: "右上角 ⚙ 打开第 2 层：远端服务器 Provider 池、QQ Bot、权限与无感 OTA",
    },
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

    fn step_trim(raw: &str) -> Result<String, String> {
        let t = raw.trim();
        if t.is_empty() {
            Err("empty".into())
        } else {
            Ok(t.to_string())
        }
    }

    fn step_len(clean: String) -> Result<usize, String> {
        Ok(clean.len())
    }

    #[test]
    fn executes_port_matched_typed_chip_circuit_and_resolves_routes() {
        let c1 = UiChipStep::new("TrimStep", "raw_str", "clean_str", ChipEffect::Pure, step_trim);
        let c2 = UiChipStep::new("LenStep", "clean_str", "char_len", ChipEffect::Pure, step_len);
        let circuit = UiCircuit2::bind("DemoCircuit", c1, c2);
        assert_eq!(circuit.execute("  humanagent  ").unwrap(), 10);

        let mismatch = UiCircuit2::bind(
            "BrokenCircuit",
            c1,
            UiChipStep::new("BadStep", "wrong_port", "char_len", ChipEffect::Pure, step_len),
        );
        assert!(mismatch.execute("ok").is_err());

        let r_home = resolve_ui_v2_route("nav.home_ceo").unwrap();
        assert_eq!(r_home.target, RouteTarget::Scene(PrimaryScene::CeoOriginHome));
        let r_client = resolve_ui_v2_route("nav.settings.client").unwrap();
        assert_eq!(
            r_client.target,
            RouteTarget::Settings(SettingsLayer::ClientConnectionAndAccount)
        );
    }
}
