//! Tier-1 Shared Micro-Chip `MC04 BentoGridPickerChip` (`O01 + O02`).
//!
//! Renders 2-column planar Bento icon cards (`.bento-2col` -> `.bento-tile`), placing the title
//! and subtitle at the top and the bespoke flat `20x20` planar SVG icon badge at the bottom-left.
//! Shared across CEO Global Bento, Project 10-Panel Bento, and Bottom-Left `+` Multimodal Injection.

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::ops::escape_html;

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
    if tiles.is_empty() {
        return String::new();
    }
    let attr = escape_html(attr_name);
    let mut out = String::with_capacity(tiles.len() * 260 + 36);
    out.push_str(r#"<div class="bento-2col">"#);
    for t in tiles {
        let icon_svg = render_icon_svg(t.icon, 18, t.dot);
        let hint_html = match &t.action_hint {
            Some(h) if !h.is_empty() => {
                format!(r#"<span style="font-size:11px;color:#7a7a7a;">{}</span>"#, escape_html(h))
            }
            _ => String::new(),
        };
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
        assert!(html.contains("#22c55e"));
        assert!(html.contains("#ef4444"));
    }
}
