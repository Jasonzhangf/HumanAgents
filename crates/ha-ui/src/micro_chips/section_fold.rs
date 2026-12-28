//! Tier-1 Shared Micro-Chip `MC12 UiV2SectionFoldChip` (`O01 + O02 + O12`).

// @chip:circuit-pure

use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use pipeline_runtime::operators::mux;
use pipeline_runtime::ontology::{CompositeChip, Effect};

#[derive(Clone, Copy, PartialEq, Eq)]
enum SectionFoldKind {
    SectionLabel,
    FoldTrigger,
    EmptyNotice,
    HistoryFooterLink,
}

#[derive(Clone, Copy)]
pub struct SectionFoldReq<'a> {
    kind: SectionFoldKind,
    first: &'a str,
    second: &'a str,
    raw_right: bool,
    compact: bool,
    is_open: bool,
    top_margin_px: u8,
}

impl<'a> SectionFoldReq<'a> {
    pub const fn section_label(
        left: &'a str,
        right: &'a str,
        raw_right: bool,
        top_margin_px: u8,
    ) -> Self {
        Self {
            kind: SectionFoldKind::SectionLabel,
            first: left,
            second: right,
            raw_right,
            compact: false,
            is_open: false,
            top_margin_px,
        }
    }

    pub const fn fold_trigger(fold_key: &'a str, label: &'a str, is_open: bool) -> Self {
        Self {
            kind: SectionFoldKind::FoldTrigger,
            first: fold_key,
            second: label,
            raw_right: false,
            compact: false,
            is_open,
            top_margin_px: 0,
        }
    }

    pub const fn empty_notice(text: &'a str, compact: bool) -> Self {
        Self {
            kind: SectionFoldKind::EmptyNotice,
            first: text,
            second: "",
            raw_right: false,
            compact,
            is_open: false,
            top_margin_px: 0,
        }
    }

    pub const fn history_footer_link(summary: &'a str) -> Self {
        Self {
            kind: SectionFoldKind::HistoryFooterLink,
            first: summary,
            second: "",
            raw_right: false,
            compact: false,
            is_open: false,
            top_margin_px: 0,
        }
    }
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

pub const CHIP_CHAIN_UI_V2_SECTION_FOLD_CHIP: ChipChainSpec<2> = ChipChainSpec::new(
    "UiV2SectionFoldChip",
    "section_fold_req",
    "section_fold_html",
    [
        ChipStepSpec::new("ui_l0_view_guard", "section_fold_req", "validated_section_fold", Effect::Pure),
        ChipStepSpec::new("ui_l0_dom_projection", "validated_section_fold", "section_fold_html", Effect::Pure),
    ],
);

pub fn ui_v2_section_fold_chip<'a>() -> impl CompositeChip<UiV2ChipPolicyTable, SectionFoldReq<'a>, String> {
    Chain2::new(
        &CHIP_CHAIN_UI_V2_SECTION_FOLD_CHIP,
        ui_l0_view_guard,
        ui_l0_dom_projection,
    )
}

fn run_sf(req: SectionFoldReq<'_>) -> String {
    ui_v2_section_fold_chip().run(&UI_V2_CHIP_POLICY_TABLE, req).unwrap_or_default()
}

pub fn render_sec_label(left: &str, right: &str) -> String {
    run_sf(SectionFoldReq::section_label(left, right, false, 0))
}
pub fn render_sec_label_spaced(left: &str, right: &str, top_margin_px: u8) -> String {
    run_sf(SectionFoldReq::section_label(left, right, false, top_margin_px))
}
pub fn render_sec_label_raw(left: &str, right_html: &str) -> String {
    run_sf(SectionFoldReq::section_label(left, right_html, true, 0))
}
pub fn render_fold_trigger(fold_key: &str, label: &str, is_open: bool) -> String {
    run_sf(SectionFoldReq::fold_trigger(fold_key, label, is_open))
}
pub fn render_empty_group_notice(text: &str) -> String {
    run_sf(SectionFoldReq::empty_notice(text, false))
}
pub fn render_empty_lane_notice(text: &str) -> String {
    run_sf(SectionFoldReq::empty_notice(text, true))
}
pub fn render_history_footer_link(summary: &str) -> String {
    run_sf(SectionFoldReq::history_footer_link(summary))
}

fn emit_section_fold_html(req: SectionFoldReq<'_>) -> String {
    mux::priority_mux_lazy(
        req,
        [
            (req.kind == SectionFoldKind::SectionLabel, emit_section_label_req),
            (req.kind == SectionFoldKind::FoldTrigger, emit_fold_trigger_req),
            (req.kind == SectionFoldKind::EmptyNotice, emit_empty_notice_req),
        ],
        emit_history_footer_req,
    )
}

fn emit_section_label_req(req: SectionFoldReq<'_>) -> String {
    let st = mux::mux2_owned(
        req.top_margin_px > 0,
        format!(r#" style="margin-top:{}px;""#, req.top_margin_px),
        String::new(),
    );
    let right = mux::mux2_owned(
        req.raw_right,
        req.second.to_string(),
        escape_html(req.second),
    );
    format!(
        r#"<div class="settings-sec-label"{st}><span>{}</span><span>{right}</span></div>"#,
        escape_html(req.first)
    )
}

fn emit_fold_trigger_req(req: SectionFoldReq<'_>) -> String {
    let (glyph, hint) = mux::mux2(
        req.is_open,
        ("▾", "收起"),
        ("▸", "展开"),
    );
    format!(
        r#"<button type="button" class="fold-trigger" data-toggle-fold="{}" aria-expanded="{}"><span>{glyph} {}</span><span>{hint}</span></button>"#,
        escape_html(req.first),
        req.is_open,
        escape_html(req.second)
    )
}

fn emit_empty_notice_req(req: SectionFoldReq<'_>) -> String {
    let pad = mux::mux2(
        req.compact,
        "10px 14px;font-size:12px",
        "14px;font-size:12.5px",
    );
    format!(
        r#"<div class="group-box" style="padding:{pad};color:var(--text-2);">{}</div>"#,
        escape_html(req.first)
    )
}

fn emit_history_footer_req(req: SectionFoldReq<'_>) -> String {
    format!(
        r#"<button type="button" class="history-footer-link" data-goto-panel="history" style="width:100%;"><span>{}</span><span>查看任务历史 ›</span></button>"#,
        escape_html(req.first)
    )
}
