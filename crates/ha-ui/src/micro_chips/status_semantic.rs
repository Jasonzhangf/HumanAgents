//! Tier-1 Shared Micro-Chip `MC01 StatusSemanticChip` (`O01 + O02`).
//!
//! Single shared micro-chip rendering `6px` status micro-dots (`#22c55e` green = normal,
//! `#ef4444` red = abnormal, neutral gray = static, zero blue), monochrome count badges,
//! and whisper status pills across all 7 top-level surface chips.

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::ops::escape_html;

/// Renders a standalone `6px` semantic micro-dot `<span class="status-dot ..."></span>`.
pub fn render_status_dot(dot: DotSemantic) -> String {
    format!(r#"<span class="{}" aria-hidden="true"></span>"#, dot.css_dot_class())
}

/// Renders an inline label prefixed by a `6px` status micro-dot (or omitted when `DotSemantic::None` and `!show_muted`).
pub fn render_dot_label(dot: DotSemantic, label: &str, show_muted: bool) -> String {
    let clean = escape_html(label);
    if dot == DotSemantic::None && !show_muted {
        return format!("<span>{clean}</span>");
    }
    let dot_html = render_status_dot(dot);
    format!(
        r#"<span class="ha-dot-label" style="display:inline-flex;align-items:center;gap:5px;">{dot_html}<span>{clean}</span></span>"#
    )
}

/// Renders a monochrome count/state capsule (`count-pill`), optionally accompanied by a semantic micro-dot.
pub fn render_count_pill(label: &str, dot: DotSemantic) -> String {
    let clean = escape_html(label);
    let modifier = match dot {
        DotSemantic::Normal => " is-live",
        DotSemantic::Abnormal => " is-warn",
        DotSemantic::None => "",
    };
    match dot {
        DotSemantic::None => format!(r#"<span class="count-pill">{clean}</span>"#),
        DotSemantic::Normal | DotSemantic::Abnormal => format!(
            r#"<span class="count-pill{modifier}" style="display:inline-flex;align-items:center;gap:4px;">{}<span>{clean}</span></span>"#,
            render_status_dot(dot)
        ),
    }
}

/// Renders a compact whisper capsule with a leading planar icon (and optional dot) + text label.
pub fn render_icon_whisper_pill(
    icon: IconId,
    dot: DotSemantic,
    label: &str,
    action_attr: Option<(&str, &str)>,
) -> String {
    let icon_html = render_icon_svg(icon, 14, dot);
    let clean_label = escape_html(label);
    if let Some((attr_k, attr_v)) = action_attr {
        let k = escape_html(attr_k);
        let v = escape_html(attr_v);
        format!(
            r#"<button type="button" class="scope-whisper-pill" {k}="{v}">{icon_html}<span class="truncate">{clean_label}</span></button>"#
        )
    } else {
        format!(
            r#"<span class="scope-whisper-pill">{icon_html}<span class="truncate">{clean_label}</span></span>"#
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_green_normal_red_abnormal_and_neutral_pills_without_blue() {
        let ok = render_count_pill("2 运行", DotSemantic::Normal);
        assert!(ok.contains("status-dot is-ok"));
        assert!(ok.contains("2 运行"));

        let err = render_count_pill("2 待审", DotSemantic::Abnormal);
        assert!(err.contains("status-dot is-prob"));

        let pill = render_icon_whisper_pill(
            IconId::NetTailscale,
            DotSemantic::Normal,
            "Tailscale · fanzhang",
            Some(("data-action", "nav.settings.client")),
        );
        assert!(pill.contains("data-action=\"nav.settings.client\""));
        assert!(pill.contains("#22c55e"));
        assert!(!pill.contains("3b82f6"));
    }
}
