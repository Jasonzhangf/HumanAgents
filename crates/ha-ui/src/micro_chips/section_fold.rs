//! Tier-1 Shared Micro-Chip `MC12 UiV2SectionFoldChip` (`O01 + O02 + O12`).

use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

#[derive(Clone, Copy)]
pub enum SectionFoldReq<'a> {
    SectionLabel { left: &'a str, right: &'a str, raw_right: bool, top_margin_px: u8 },
    FoldTrigger { fold_key: &'a str, label: &'a str, is_open: bool },
    EmptyNotice { text: &'a str, compact: bool },
    HistoryFooterLink(&'a str),
}

#[derive(Clone, Copy)]
pub struct ValidatedSectionFoldReq<'a>(SectionFoldReq<'a>);
const _: () = assert!(std::mem::size_of::<SectionFoldReq<'static>>() <= 64);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for SectionFoldReq<'a> {
    type Output = ValidatedSectionFoldReq<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        Ok(ValidatedSectionFoldReq(req))
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for ValidatedSectionFoldReq<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<String, String> {
        Ok(emit_section_fold_html(req.0))
    }
}

#[compile_chips(typed)]
pub fn ui_v2_section_fold_chip<'a>() -> impl CompositeChip<UiV2ChipPolicyTable, SectionFoldReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2SectionFoldChip",
        "section_fold_req",
        "section_fold_html",
        [
            Chip::new("ui_l0_view_guard", "section_fold_req", "validated_section_fold", Effect::Pure, ui_l0_view_guard),
            Chip::new("ui_l0_dom_projection", "validated_section_fold", "section_fold_html", Effect::Pure, ui_l0_dom_projection),
        ],
    )
}

fn run_sf(req: SectionFoldReq<'_>) -> String {
    ui_v2_section_fold_chip().run(&UI_V2_CHIP_POLICY_TABLE, req).unwrap_or_default()
}

pub fn render_sec_label(left: &str, right: &str) -> String {
    run_sf(SectionFoldReq::SectionLabel { left, right, raw_right: false, top_margin_px: 0 })
}
pub fn render_sec_label_spaced(left: &str, right: &str, top_margin_px: u8) -> String {
    run_sf(SectionFoldReq::SectionLabel { left, right, raw_right: false, top_margin_px })
}
pub fn render_sec_label_raw(left: &str, right_html: &str) -> String {
    run_sf(SectionFoldReq::SectionLabel { left, right: right_html, raw_right: true, top_margin_px: 0 })
}
pub fn render_fold_trigger(fold_key: &str, label: &str, is_open: bool) -> String {
    run_sf(SectionFoldReq::FoldTrigger { fold_key, label, is_open })
}
pub fn render_empty_group_notice(text: &str) -> String {
    run_sf(SectionFoldReq::EmptyNotice { text, compact: false })
}
pub fn render_empty_lane_notice(text: &str) -> String {
    run_sf(SectionFoldReq::EmptyNotice { text, compact: true })
}
pub fn render_history_footer_link(summary: &str) -> String {
    run_sf(SectionFoldReq::HistoryFooterLink(summary))
}

fn emit_section_fold_html(req: SectionFoldReq<'_>) -> String {
    match req {
        SectionFoldReq::SectionLabel { left, right, raw_right, top_margin_px } => {
            let st = if top_margin_px > 0 { format!(r#" style="margin-top:{top_margin_px}px;""#) } else { String::new() };
            let r = if raw_right { right.to_string() } else { escape_html(right) };
            format!(r#"<div class="settings-sec-label"{st}><span>{}</span><span>{r}</span></div>"#, escape_html(left))
        }
        SectionFoldReq::FoldTrigger { fold_key, label, is_open } => {
            let (glyph, hint) = if is_open { ("▾", "收起") } else { ("▸", "展开") };
            format!(
                r#"<button type="button" class="fold-trigger" data-toggle-fold="{}" aria-expanded="{is_open}"><span>{glyph} {}</span><span>{hint}</span></button>"#,
                escape_html(fold_key), escape_html(label)
            )
        }
        SectionFoldReq::EmptyNotice { text, compact } => {
            let pad = if compact { "10px 14px;font-size:12px" } else { "14px;font-size:12.5px" };
            format!(r#"<div class="group-box" style="padding:{pad};color:var(--text-2);">{}</div>"#, escape_html(text))
        }
        SectionFoldReq::HistoryFooterLink(summary) => format!(
            r#"<button type="button" class="history-footer-link" data-goto-panel="history" style="width:100%;"><span>{}</span><span>查看任务历史 ›</span></button>"#,
            escape_html(summary)
        ),
    }
}
