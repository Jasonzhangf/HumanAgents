//! Tier-1 Shared Micro-Chip `MC04 BentoGridPickerChip` (`O01 + O02`).

// @chip:circuit-pure
//!
//! Renders 2-column planar Bento icon cards (`.bento-2col` -> `.bento-tile`), placing the title
//! and subtitle at the top and the bespoke flat `20x20` planar SVG icon badge at the bottom-left.
//! Shared across CEO Global Bento, Project 10-Panel Bento, and Bottom-Left `+` Multimodal Injection.

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::operators::mux;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

#[derive(Clone, Copy)]
pub struct BentoGridReq<'a> {
    pub attr_name: &'a str,
    pub tiles: &'a [BentoTileSpec],
}
#[derive(Clone, Copy)]
pub struct ValidatedBentoGridReq<'a> {
    attr_name: &'a str,
    tiles: &'a [BentoTileSpec],
}

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for BentoGridReq<'a> {
    type Output = ValidatedBentoGridReq<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        Ok(ValidatedBentoGridReq {
            attr_name: req.attr_name,
            tiles: req.tiles,
        })
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for ValidatedBentoGridReq<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<String, String> {
        Ok(emit_bento_grid(req.attr_name, req.tiles))
    }
}

#[compile_chips(typed)]
pub fn ui_v2_bento_grid_picker_chip<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, BentoGridReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2BentoGridPickerChip",
        "bento_grid_req",
        "bento_grid_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "bento_grid_req",
                "validated_bento_grid",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "validated_bento_grid",
                "bento_grid_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
    )
}

#[derive(Debug, Clone)]
pub struct BentoTileSpec {
    pub key: String,
    pub title: String,
    pub subtitle: String,
    pub icon: IconId,
    pub dot: DotSemantic,
    pub action_hint: Option<String>,
}

/// Renders a `.bento-2col` grid where each tile emits `attr_name="<tile.key>"`.
pub fn render_bento_grid(attr_name: &str, tiles: &[BentoTileSpec]) -> String {
    ui_v2_bento_grid_picker_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, BentoGridReq { attr_name, tiles })
        .unwrap_or_default()
}

fn emit_bento_grid(attr_name: &str, tiles: &[BentoTileSpec]) -> String {
    mux::mux2_lazy(
        tiles.is_empty(),
        (attr_name, tiles),
        |_| String::new(),
        |(attr_name, tiles)| emit_bento_grid_non_empty(attr_name, tiles),
    )
}

fn emit_bento_grid_non_empty(attr_name: &str, tiles: &[BentoTileSpec]) -> String {
    let attr = escape_html(attr_name);
    let mut out = String::with_capacity(tiles.len() * 260 + 36);
    out.push_str(r#"<div class="bento-2col">"#);
    for t in tiles {
        let icon_svg = render_icon_svg(t.icon, 18, t.dot);
        let hint_html = t
            .action_hint
            .as_deref()
            .filter(|h| !h.is_empty())
            .map(|h| format!(r#"<span style="font-size:11px;color:var(--text-muted);">{}</span>"#, escape_html(h)))
            .unwrap_or_default();
        out.push_str(&format!(
            r#"<button type="button" class="bento-tile" {attr}="{}"><div><div class="bento-t1">{}</div><div class="bento-t2">{}</div></div><div style="width:100%;display:flex;align-items:center;justify-content:space-between;margin-top:6px;"><span class="bento-icon-badge">{icon_svg}</span>{hint_html}</div></button>"#,
            escape_html(&t.key),
            escape_html(&t.title),
            escape_html(&t.subtitle),
        ));
    }
    out.push_str("</div>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_two_column_bento_cards_with_planar_icons_and_semantic_dots() {
        let tiles = vec![
            BentoTileSpec {
                key: "board".into(),
                title: "Board 看板".into(),
                subtitle: "2 正常执行 · 五泳道".into(),
                icon: IconId::PanelBoard,
                dot: DotSemantic::Normal,
                action_hint: Some("展开 ›".into()),
            },
            BentoTileSpec {
                key: "bugs".into(),
                title: "Bugs 账本".into(),
                subtitle: "1 项 P1 待派".into(),
                icon: IconId::PanelBugs,
                dot: DotSemantic::Abnormal,
                action_hint: Some("展开 ›".into()),
            },
        ];
        let html = render_bento_grid("data-goto-panel", &tiles);
        assert!(html.contains(r#"data-goto-panel="board""#));
        assert!(html.contains(r#"data-icon="p_board""#));
        assert!(html.contains("var(--status-success)"));
        assert!(html.contains("var(--status-danger)"));
    }
}
