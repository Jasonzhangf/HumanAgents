//! Tier-1 Shared Micro-Chip `MC03 PillTabStripChip` (`O01`).
//!
//! Renders both:
//! 1. Two-segment tier switchers (`.settings-tier-seg`, e.g. `1. App 端 · 连接与账号` vs `2. 远端 · 服务器与 Provider`);
//! 2. Horizontal scrollable monochrome pill tab strips (`.pill-tabs` -> `.pill-tab.is-active` pure white fill + black text).

use crate::ops::escape_html;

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
    let attr = escape_html(attr_name);
    let render_btn = |opt: TabOption<'_>| {
        let active_cls = if opt.key == active_key { " is-active" } else { "" };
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
    if tabs.is_empty() {
        return String::new();
    }
    let attr = escape_html(attr_name);
    let mut out = String::with_capacity(tabs.len() * 96 + 32);
    out.push_str(r#"<div class="pill-tabs">"#);
    for tab in tabs {
        let active_cls = if tab.key == active_key { " is-active" } else { "" };
        out.push_str(&format!(
            r#"<button type="button" class="pill-tab{active_cls}" {attr}="{}">{}</button>"#,
            escape_html(tab.key),
            escape_html(tab.label)
        ));
    }
    out.push_str("</div>");
    out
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
