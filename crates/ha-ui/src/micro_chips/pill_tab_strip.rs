//! Tier-1 Shared Micro-Chip `MC03 PillTabStripChip` (`O01`).

// @chip:circuit-pure
//!
//! Renders both:
//! 1. Two-segment tier switchers (`.settings-tier-seg`, e.g. `1. App 端 · 连接与账号` vs `2. 远端 · 服务器与 Provider`);
//! 2. Horizontal scrollable monochrome pill tab strips (`.pill-tabs` -> `.pill-tab.is-active` pure white fill + black text).

use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::operators::mux;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PillTabStripKind {
    TwoTier,
    Strip,
}

pub struct PillTabStripSpec<'a> {
    kind: PillTabStripKind,
    attr_name: &'a str,
    left: TabOption<'a>,
    right: TabOption<'a>,
    tabs: &'a [TabOption<'a>],
    active_key: &'a str,
}

#[derive(Clone, Copy)]
pub struct PillTabStripReq<'a>(pub &'a PillTabStripSpec<'a>);
#[derive(Clone, Copy)]
pub struct ValidatedPillTabStripReq<'a>(&'a PillTabStripSpec<'a>);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for PillTabStripReq<'a> {
    type Output = ValidatedPillTabStripReq<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        Ok(ValidatedPillTabStripReq(req.0))
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for ValidatedPillTabStripReq<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<String, String> {
        let spec = req.0;
        Ok(mux::mux2_lazy(
            spec.kind == PillTabStripKind::TwoTier,
            (spec.attr_name, spec.left, spec.right, spec.tabs, spec.active_key),
            |(attr_name, left, right, _, active_key)| {
                emit_two_tier_switcher(attr_name, left, right, active_key)
            },
            |(attr_name, _, _, tabs, active_key)| {
                emit_pill_tab_strip(attr_name, tabs, active_key)
            },
        ))
    }
}

#[compile_chips(typed)]
pub fn ui_v2_pill_tab_strip_chip<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, PillTabStripReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2PillTabStripChip",
        "pill_tab_req",
        "pill_tab_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "pill_tab_req",
                "validated_pill_tab",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "validated_pill_tab",
                "pill_tab_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TabOption<'a> {
    pub key: &'a str,
    pub label: &'a str,
}

/// Renders a 2-column monochrome tier switcher (`.settings-tier-seg`).
pub fn render_two_tier_switcher(
    attr_name: &str,
    left: TabOption<'_>,
    right: TabOption<'_>,
    active_key: &str,
) -> String {
    let spec = PillTabStripSpec {
        kind: PillTabStripKind::TwoTier,
        attr_name,
        left,
        right,
        tabs: &[],
        active_key,
    };
    let rendered = ui_v2_pill_tab_strip_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, PillTabStripReq(&spec))
        .unwrap_or_default();
    rendered
}

fn emit_two_tier_switcher(
    attr_name: &str,
    left: TabOption<'_>,
    right: TabOption<'_>,
    active_key: &str,
) -> String {
    let attr = escape_html(attr_name);
    let render_btn = |opt: TabOption<'_>| {
        let active_cls = mux::mux2(opt.key == active_key, " is-active", "");
        format!(
            r#"<button type="button" class="settings-tier-btn{active_cls}" {attr}="{}"><span>{}</span></button>"#,
            escape_html(opt.key),
            escape_html(opt.label)
        )
    };
    format!(
        r#"<div class="settings-tier-seg">{}{}</div>"#,
        render_btn(left),
        render_btn(right)
    )
}

/// Renders a horizontal scrollable monochrome pill tab strip (`.pill-tabs`).
pub fn render_pill_tab_strip(attr_name: &str, tabs: &[TabOption<'_>], active_key: &str) -> String {
    let spec = PillTabStripSpec {
        kind: PillTabStripKind::Strip,
        attr_name,
        left: TabOption { key: "", label: "" },
        right: TabOption { key: "", label: "" },
        tabs,
        active_key,
    };
    let rendered = ui_v2_pill_tab_strip_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, PillTabStripReq(&spec))
        .unwrap_or_default();
    rendered
}

fn emit_pill_tab_strip(attr_name: &str, tabs: &[TabOption<'_>], active_key: &str) -> String {
    mux::mux2_lazy(
        tabs.is_empty(),
        (attr_name, tabs, active_key),
        |_| String::new(),
        |(attr_name, tabs, active_key)| {
            let attr = escape_html(attr_name);
            let mut out = String::with_capacity(tabs.len() * 96 + 32);
            out.push_str(r#"<div class="pill-tabs">"#);
            for tab in tabs {
                let active_cls = mux::mux2(tab.key == active_key, " is-active", "");
                out.push_str(&format!(
                    r#"<button type="button" class="pill-tab{active_cls}" {attr}="{}">{}</button>"#,
                    escape_html(tab.key),
                    escape_html(tab.label)
                ));
            }
            out.push_str("</div>");
            out
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_exact_active_tier_and_pill_tab() {
        let seg = render_two_tier_switcher(
            "data-s-layer",
            TabOption { key: "client", label: "1. App 端" },
            TabOption { key: "server", label: "2. 远端" },
            "client",
        );
        assert!(seg.contains(r#"class="settings-tier-btn is-active" data-s-layer="client""#));
        assert!(seg.contains(r#"class="settings-tier-btn" data-s-layer="server""#));

        let strip = render_pill_tab_strip(
            "data-p-tab",
            &[
                TabOption { key: "board", label: "Board 五泳道" },
                TabOption { key: "graph", label: "Graph 拓扑" },
            ],
            "graph",
        );
        assert!(strip.contains(r#"class="pill-tab is-active" data-p-tab="graph""#));
    }
}
