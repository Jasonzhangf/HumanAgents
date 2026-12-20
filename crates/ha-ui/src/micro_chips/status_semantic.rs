//! Tier-1 Shared Micro-Chip `MC01 StatusSemanticChip` (`O01 + O02`).
//!
//! Single shared micro-chip rendering `6px` status micro-dots (`#22c55e` green = normal,
//! `#ef4444` red = abnormal, neutral gray = static, zero blue), monochrome count badges,
//! and whisper status pills across all 7 top-level surface chips.

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

pub enum StatusSemanticSpec<'a> {
    Dot(DotSemantic),
    DotLabel {
        dot: DotSemantic,
        label: &'a str,
        show_muted: bool,
    },
    CountPill {
        label: &'a str,
        dot: DotSemantic,
    },
    IconWhisper {
        icon: IconId,
        dot: DotSemantic,
        label: &'a str,
        action_attr: Option<(&'a str, &'a str)>,
    },
}

#[derive(Clone, Copy)]
pub struct StatusSemanticReq<'a>(pub &'a StatusSemanticSpec<'a>);
#[derive(Clone, Copy)]
pub struct ValidatedStatusSemanticReq<'a>(&'a StatusSemanticSpec<'a>);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for StatusSemanticReq<'a> {
    type Output = ValidatedStatusSemanticReq<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        Ok(ValidatedStatusSemanticReq(req.0))
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for ValidatedStatusSemanticReq<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<String, String> {
        Ok(match *req.0 {
            StatusSemanticSpec::Dot(dot) => emit_status_dot(dot),
            StatusSemanticSpec::DotLabel {
                dot,
                label,
                show_muted,
            } => emit_dot_label(dot, label, show_muted),
            StatusSemanticSpec::CountPill { label, dot } => emit_count_pill(label, dot),
            StatusSemanticSpec::IconWhisper {
                icon,
                dot,
                label,
                action_attr,
            } => emit_icon_whisper_pill(icon, dot, label, action_attr),
        })
    }
}

#[compile_chips(typed)]
pub fn ui_v2_status_semantic_chip<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, StatusSemanticReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2StatusSemanticChip",
        "status_semantic_req",
        "status_semantic_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "status_semantic_req",
                "validated_status_semantic",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "validated_status_semantic",
                "status_semantic_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
    )
}

/// Renders a standalone `6px` semantic micro-dot `<span class="status-dot ..."></span>`.
pub fn render_status_dot(dot: DotSemantic) -> String {
    let spec = StatusSemanticSpec::Dot(dot);
    let rendered = ui_v2_status_semantic_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, StatusSemanticReq(&spec))
        .unwrap_or_default();
    rendered
}

fn emit_status_dot(dot: DotSemantic) -> String {
    format!(r#"<span class="{}" aria-hidden="true"></span>"#, dot.css_dot_class())
}

/// Renders an inline label prefixed by a `6px` status micro-dot (or omitted when `DotSemantic::None` and `!show_muted`).
pub fn render_dot_label(dot: DotSemantic, label: &str, show_muted: bool) -> String {
    let spec = StatusSemanticSpec::DotLabel {
        dot,
        label,
        show_muted,
    };
    let rendered = ui_v2_status_semantic_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, StatusSemanticReq(&spec))
        .unwrap_or_default();
    rendered
}

fn emit_dot_label(dot: DotSemantic, label: &str, show_muted: bool) -> String {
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
    let spec = StatusSemanticSpec::CountPill { label, dot };
    let rendered = ui_v2_status_semantic_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, StatusSemanticReq(&spec))
        .unwrap_or_default();
    rendered
}

fn emit_count_pill(label: &str, dot: DotSemantic) -> String {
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
    let spec = StatusSemanticSpec::IconWhisper {
        icon,
        dot,
        label,
        action_attr,
    };
    let rendered = ui_v2_status_semantic_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, StatusSemanticReq(&spec))
        .unwrap_or_default();
    rendered
}

fn emit_icon_whisper_pill(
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
