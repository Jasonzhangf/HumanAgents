//! Tier-1 Shared Micro-Chip `MC13 UiV2ActionBarCardChip` (`O01 + O02 + O12`).

use crate::micro_chips::form_field_card::{render_form_control_flex_row, FormControlSpec};
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

#[derive(Debug, Clone, Copy)]
pub struct ChipBtn<'a> {
    pub label: &'a str,
    pub attr1: (&'a str, &'a str),
    pub attr2: Option<(&'a str, &'a str)>,
    pub attr3: Option<(&'a str, &'a str)>,
    pub attr4: Option<(&'a str, &'a str)>,
    pub primary: bool,
    pub danger: bool,
}

impl<'a> ChipBtn<'a> {
    pub const fn attr(label: &'a str, k: &'a str, v: &'a str, primary: bool) -> Self {
        Self { label, attr1: (k, v), attr2: None, attr3: None, attr4: None, primary, danger: false }
    }
    pub const fn bop(label: &'a str, op: &'a str, arg1: Option<&'a str>, primary: bool) -> Self {
        let attr2 = match arg1 { Some(a) => Some(("data-bop-arg1", a)), None => None };
        Self { label, attr1: ("data-bop", op), attr2, attr3: None, attr4: None, primary, danger: false }
    }
    pub const fn bop3(label: &'a str, op: &'a str, arg1: &'a str, arg2: &'a str, arg3: &'a str, primary: bool) -> Self {
        Self {
            label,
            attr1: ("data-bop", op),
            attr2: Some(("data-bop-arg1", arg1)),
            attr3: Some(("data-bop-arg2", arg2)),
            attr4: Some(("data-bop-arg3", arg3)),
            primary,
            danger: false,
        }
    }
    pub const fn task_act(label: &'a str, act: &'a str, tid: &'a str, primary: bool) -> Self {
        Self { label, attr1: ("data-task-act", act), attr2: Some(("data-tid", tid)), attr3: None, attr4: None, primary, danger: false }
    }
    pub const fn task_danger(label: &'a str, act: &'a str, tid: &'a str) -> Self {
        Self { label, attr1: ("data-task-act", act), attr2: Some(("data-tid", tid)), attr3: None, attr4: None, primary: false, danger: true }
    }
    pub const fn with_attr2(mut self, k: &'a str, v: &'a str) -> Self { self.attr2 = Some((k, v)); self }
    pub const fn with_attr3(mut self, k: &'a str, v: &'a str) -> Self { self.attr3 = Some((k, v)); self }
}

pub struct EntityCardSpec<'a> {
    pub title: &'a str,
    pub right_html: &'a str,
    pub subtitle: Option<&'a str>,
    pub mono_subtitle: bool,
    pub extra_html: &'a str,
    pub btns: &'a [ChipBtn<'a>],
}

pub struct InlineSubmitRowSpec<'a> {
    pub input_id: &'a str,
    pub value: &'a str,
    pub placeholder: &'a str,
    pub submit_label: &'a str,
    pub submit_attr: &'a str,
    pub submit_val: &'a str,
    pub chip_submit: bool,
}

#[derive(Clone, Copy)]
pub enum ActionBarCardReq<'a> {
    Btn(&'a ChipBtn<'a>),
    BtnStrip(&'a [ChipBtn<'a>]),
    EntityCard(&'a EntityCardSpec<'a>),
    InlineSubmitRow(&'a InlineSubmitRowSpec<'a>),
}

#[derive(Clone, Copy)]
pub struct ValidatedActionBarCardReq<'a>(ActionBarCardReq<'a>);
const _: () = assert!(std::mem::size_of::<ActionBarCardReq<'static>>() <= 64);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for ActionBarCardReq<'a> {
    type Output = ValidatedActionBarCardReq<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> { Ok(ValidatedActionBarCardReq(req)) }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for ValidatedActionBarCardReq<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<String, String> { Ok(emit_action_bar_card_html(req.0)) }
}

#[compile_chips(typed)]
pub fn ui_v2_action_bar_card_chip<'a>() -> impl CompositeChip<UiV2ChipPolicyTable, ActionBarCardReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2ActionBarCardChip",
        "action_bar_card_req",
        "action_bar_card_html",
        [
            Chip::new("ui_l0_view_guard", "action_bar_card_req", "validated_action_bar_card", Effect::Pure, ui_l0_view_guard),
            Chip::new("ui_l0_dom_projection", "validated_action_bar_card", "action_bar_card_html", Effect::Pure, ui_l0_dom_projection),
        ],
    )
}

fn run_ac(req: ActionBarCardReq<'_>) -> String {
    ui_v2_action_bar_card_chip().run(&UI_V2_CHIP_POLICY_TABLE, req).unwrap_or_default()
}

pub fn render_chip_btn(btn: &ChipBtn<'_>) -> String { run_ac(ActionBarCardReq::Btn(btn)) }
pub fn render_chip_btn_strip(btns: &[ChipBtn<'_>]) -> String { run_ac(ActionBarCardReq::BtnStrip(btns)) }
pub fn render_entity_action_card(spec: &EntityCardSpec<'_>) -> String { run_ac(ActionBarCardReq::EntityCard(spec)) }
pub fn render_inline_input_submit_row(spec: &InlineSubmitRowSpec<'_>) -> String { run_ac(ActionBarCardReq::InlineSubmitRow(spec)) }

fn push_btn_html(out: &mut String, btn: &ChipBtn<'_>) {
    let cls = if btn.danger { "chip-btn is-danger" } else { "chip-btn" };
    let st = if btn.primary { r#" style="background:#ffffff;color:#000000;font-weight:650;""# } else { "" };
    out.push_str(&format!(r#"<button type="button" class="{cls}"{st} {}="{}""#, escape_html(btn.attr1.0), escape_html(btn.attr1.1)));
    for (k, v) in [btn.attr2, btn.attr3, btn.attr4].into_iter().flatten() {
        out.push_str(&format!(r#" {}="{}""#, escape_html(k), escape_html(v)));
    }
    out.push_str(&format!(">{}</button>", escape_html(btn.label)));
}

fn emit_action_bar_card_html(req: ActionBarCardReq<'_>) -> String {
    match req {
        ActionBarCardReq::Btn(btn) => { let mut o = String::with_capacity(128); push_btn_html(&mut o, btn); o }
        ActionBarCardReq::BtnStrip(btns) => {
            if btns.is_empty() { return String::new(); }
            let mut o = String::from(r#"<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;">"#);
            for b in btns { push_btn_html(&mut o, b); }
            o.push_str("</div>");
            o
        }
        ActionBarCardReq::EntityCard(spec) => {
            let mut o = format!(
                r#"<div class="group-box" style="padding:11px 14px;"><div style="display:flex;justify-content:space-between;align-items:center;gap:8px;"><strong style="color:#ffffff;font-size:13px;">{}</strong>{}</div>"#,
                escape_html(spec.title), spec.right_html
            );
            if let Some(sub) = spec.subtitle.filter(|s| !s.is_empty()) {
                let font = if spec.mono_subtitle { "font-size:11.5px;color:var(--text-2);font-family:var(--font-mono);margin-top:3px;" } else { "font-size:12px;color:var(--text-2);margin-top:4px;" };
                o.push_str(&format!(r#"<div style="{font}">{}</div>"#, escape_html(sub)));
            }
            o.push_str(spec.extra_html);
            if !spec.btns.is_empty() {
                o.push_str(r#"<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;">"#);
                for b in spec.btns { push_btn_html(&mut o, b); }
                o.push_str("</div>");
            }
            o.push_str("</div>");
            o
        }
        ActionBarCardReq::InlineSubmitRow(spec) => {
            let controls = [
                FormControlSpec::text(spec.input_id, spec.value, spec.placeholder),
                FormControlSpec::SubmitBtn {
                    label: spec.submit_label,
                    attr: spec.submit_attr,
                    val: spec.submit_val,
                    chip_style: spec.chip_submit,
                },
            ];
            render_form_control_flex_row(&controls, 6, 0)
        }
    }
}
