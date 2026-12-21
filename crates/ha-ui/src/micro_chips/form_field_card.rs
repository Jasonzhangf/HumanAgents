//! Tier-1 Shared Micro-Chip `MC14 UiV2FormFieldCardChip` (`O01 + O02 + O12`).
//! Single authoritative DOM generator for `.mono-field-row` cards, `<input>`, `<select>`, and submit strips.

use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

#[derive(Clone, Copy)]
pub enum FormControlSpec<'a> {
    TextInput { id: &'a str, input_type: &'a str, value: &'a str, placeholder: &'a str, width_px: u16, extra_attrs: &'a str },
    Select { id: &'a str, options: &'a [(&'a str, &'a str)], selected: &'a str, width_px: u16 },
    SubmitBtn { label: &'a str, attr: &'a str, val: &'a str, chip_style: bool },
}

impl<'a> FormControlSpec<'a> {
    pub const fn text(id: &'a str, value: &'a str, placeholder: &'a str) -> Self {
        Self::TextInput { id, input_type: "text", value, placeholder, width_px: 0, extra_attrs: "" }
    }
    pub const fn text_w(id: &'a str, value: &'a str, placeholder: &'a str, width_px: u16) -> Self {
        Self::TextInput { id, input_type: "text", value, placeholder, width_px, extra_attrs: "" }
    }
    pub const fn password(id: &'a str, placeholder: &'a str) -> Self {
        Self::TextInput { id, input_type: "password", value: "", placeholder, width_px: 0, extra_attrs: "" }
    }
    pub const fn select(id: &'a str, options: &'a [(&'a str, &'a str)], selected: &'a str, width_px: u16) -> Self {
        Self::Select { id, options, selected, width_px }
    }
    pub const fn bop_submit(label: &'a str, form_key: &'a str) -> Self {
        Self::SubmitBtn { label, attr: "data-bop-form", val: form_key, chip_style: false }
    }
}

#[derive(Clone, Copy)]
pub struct FormFieldRowSpec<'a> {
    pub caption_left: Option<&'a str>,
    pub caption_right_html: Option<&'a str>,
    pub first_line: &'a [FormControlSpec<'a>],
    pub extra_lines: &'a [&'a [FormControlSpec<'a>]],
    pub footer_html: &'a str,
}

impl<'a> FormFieldRowSpec<'a> {
    pub const fn controls(first_line: &'a [FormControlSpec<'a>]) -> Self {
        Self { caption_left: None, caption_right_html: None, first_line, extra_lines: &[], footer_html: "" }
    }
    pub const fn multi(first_line: &'a [FormControlSpec<'a>], extra_lines: &'a [&'a [FormControlSpec<'a>]]) -> Self {
        Self { caption_left: None, caption_right_html: None, first_line, extra_lines, footer_html: "" }
    }
    pub const fn captioned(caption: &'a str, first_line: &'a [FormControlSpec<'a>], extra_lines: &'a [&'a [FormControlSpec<'a>]]) -> Self {
        Self { caption_left: Some(caption), caption_right_html: None, first_line, extra_lines, footer_html: "" }
    }
    pub const fn captioned_rich(caption_left: &'a str, right_html: &'a str, first_line: &'a [FormControlSpec<'a>], footer_html: &'a str) -> Self {
        Self { caption_left: Some(caption_left), caption_right_html: Some(right_html), first_line, extra_lines: &[], footer_html }
    }
}

#[derive(Clone, Copy)]
pub enum FormFieldCardReq<'a> {
    Card(&'a [FormFieldRowSpec<'a>]),
    BareRows(&'a [FormFieldRowSpec<'a>]),
    ControlFlexRow { controls: &'a [FormControlSpec<'a>], margin_top_px: u8, margin_bottom_px: u8 },
}

#[derive(Clone, Copy)]
pub struct ValidatedFormFieldCardReq<'a>(FormFieldCardReq<'a>);
const _: () = assert!(std::mem::size_of::<FormFieldCardReq<'static>>() <= 64);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for FormFieldCardReq<'a> {
    type Output = ValidatedFormFieldCardReq<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> { Ok(ValidatedFormFieldCardReq(req)) }
}
impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for ValidatedFormFieldCardReq<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<String, String> { Ok(emit_form_field_card_html(req.0)) }
}

#[compile_chips(typed)]
pub fn ui_v2_form_field_card_chip<'a>() -> impl CompositeChip<UiV2ChipPolicyTable, FormFieldCardReq<'a>, String> {
    StaticChain::bind_chips("UiV2FormFieldCardChip", "form_field_card_req", "form_field_card_html", [
        Chip::new("ui_l0_view_guard", "form_field_card_req", "validated_form_field_card", Effect::Pure, ui_l0_view_guard),
        Chip::new("ui_l0_dom_projection", "validated_form_field_card", "form_field_card_html", Effect::Pure, ui_l0_dom_projection),
    ])
}

fn run_fc(req: FormFieldCardReq<'_>) -> String { ui_v2_form_field_card_chip().run(&UI_V2_CHIP_POLICY_TABLE, req).unwrap_or_default() }
pub fn render_form_field_card(rows: &[FormFieldRowSpec<'_>]) -> String { run_fc(FormFieldCardReq::Card(rows)) }
pub fn render_form_bare_rows(rows: &[FormFieldRowSpec<'_>]) -> String { run_fc(FormFieldCardReq::BareRows(rows)) }
pub fn render_form_control_flex_row(controls: &[FormControlSpec<'_>], margin_top_px: u8, margin_bottom_px: u8) -> String {
    run_fc(FormFieldCardReq::ControlFlexRow { controls, margin_top_px, margin_bottom_px })
}

fn width_style(w: u16) -> String {
    if w == 0 { "margin-top:0;flex:1;".into() } else { format!("margin-top:0;width:{w}px;") }
}

fn push_control_html(out: &mut String, ctrl: &FormControlSpec<'_>) {
    match *ctrl {
        FormControlSpec::TextInput { id, input_type, value, placeholder, width_px, extra_attrs } => {
            let val_attr = if value.is_empty() { String::new() } else { format!(r#" value="{}""#, escape_html(value)) };
            let ph_attr = if placeholder.is_empty() { String::new() } else { format!(r#" placeholder="{}""#, escape_html(placeholder)) };
            let ac = if input_type == "password" { "new-password" } else { "off" };
            out.push_str(&format!(r#"<input type="{}" id="{}" class="mono-input" style="{}"{val_attr}{ph_attr}{extra_attrs} autocomplete="{ac}" />"#, escape_html(input_type), escape_html(id), width_style(width_px)));
        }
        FormControlSpec::Select { id, options, selected, width_px } => {
            out.push_str(&format!(r#"<select id="{}" class="mono-input" style="{}">"#, escape_html(id), width_style(width_px)));
            for &(v, lbl) in options {
                out.push_str(&format!(r#"<option value="{}"{}>{}</option>"#, escape_html(v), if v == selected { " selected" } else { "" }, escape_html(lbl)));
            }
            out.push_str("</select>");
        }
        FormControlSpec::SubmitBtn { label, attr, val, chip_style } => {
            let cls = if chip_style { "chip-btn" } else { "mini-pill-action" };
            out.push_str(&format!(r#"<button type="button" class="{cls}" {}="{}" style="background:#ffffff;color:#000000;font-weight:650;flex-shrink:0;">{}</button>"#, escape_html(attr), escape_html(val), escape_html(label)));
        }
    }
}

fn push_control_line(out: &mut String, controls: &[FormControlSpec<'_>], mt: u8, mb: u8) {
    if controls.is_empty() { return; }
    let mut st = String::from("display:flex;gap:6px;");
    if mt > 0 { st.push_str(&format!("margin-top:{mt}px;")); }
    if mb > 0 { st.push_str(&format!("margin-bottom:{mb}px;")); }
    out.push_str(&format!(r#"<div style="{st}">"#));
    for c in controls { push_control_html(out, c); }
    out.push_str("</div>");
}

fn push_field_rows(out: &mut String, rows: &[FormFieldRowSpec<'_>]) {
    for r in rows {
        out.push_str(r#"<div class="mono-field-row">"#);
        if let Some(left) = r.caption_left {
            match r.caption_right_html {
                Some(rh) => out.push_str(&format!(r#"<div style="display:flex;justify-content:space-between;align-items:center;font-size:11.5px;color:var(--text-2);"><span>{}</span>{rh}</div>"#, escape_html(left))),
                None => out.push_str(&format!(r#"<div style="font-size:11.5px;color:var(--text-2);">{}</div>"#, escape_html(left))),
            }
        }
        push_control_line(out, r.first_line, if r.caption_left.is_some() { 6 } else { 0 }, 0);
        for line in r.extra_lines { push_control_line(out, line, 6, 0); }
        out.push_str(r.footer_html);
        out.push_str("</div>");
    }
}

fn emit_form_field_card_html(req: FormFieldCardReq<'_>) -> String {
    match req {
        FormFieldCardReq::Card(rows) => { let mut o = String::from(r#"<div class="group-box">"#); push_field_rows(&mut o, rows); o.push_str("</div>"); o }
        FormFieldCardReq::BareRows(rows) => { let mut o = String::with_capacity(512); push_field_rows(&mut o, rows); o }
        FormFieldCardReq::ControlFlexRow { controls, margin_top_px, margin_bottom_px } => { let mut o = String::with_capacity(256); push_control_line(&mut o, controls, margin_top_px, margin_bottom_px); o }
    }
}
