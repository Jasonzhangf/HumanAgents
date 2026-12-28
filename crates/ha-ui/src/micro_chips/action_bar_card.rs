//! Tier-1 Shared Micro-Chip `MC13 UiV2ActionBarCardChip` (`O01 + O02 + O12`).

// @chip:circuit-pure

use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use pipeline_runtime::operators::mux;
use pipeline_runtime::ontology::{CompositeChip, Effect};

#[derive(Debug, Clone, Copy)]
pub struct ChipBtn<'a> {
    pub label: &'a str,
    pub attr1: (&'a str, &'a str),
    pub attr2: Option<(&'a str, &'a str)>,
    pub attr3: Option<(&'a str, &'a str)>,
    pub primary: bool,
    pub danger: bool,
}

impl<'a> ChipBtn<'a> {
    pub const fn attr(label: &'a str, k: &'a str, v: &'a str, primary: bool) -> Self {
        Self { label, attr1: (k, v), attr2: None, attr3: None, primary, danger: false }
    }
    pub fn bop(label: &'a str, op: &'a str, arg1: Option<&'a str>, primary: bool) -> Self {
        let attr2 = arg1.map(|a| ("data-bop-arg1", a));
        Self { label, attr1: ("data-bop", op), attr2, attr3: None, primary, danger: false }
    }
    pub const fn task_act(label: &'a str, act: &'a str, tid: &'a str, primary: bool) -> Self {
        Self { label, attr1: ("data-task-act", act), attr2: Some(("data-tid", tid)), attr3: None, primary, danger: false }
    }
    pub const fn task_danger(label: &'a str, act: &'a str, tid: &'a str) -> Self {
        Self { label, attr1: ("data-task-act", act), attr2: Some(("data-tid", tid)), attr3: None, primary: false, danger: true }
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActionBarCardKind {
    Btn,
    BtnStrip,
    EntityCard,
    InlineSubmitRow,
}

#[derive(Clone, Copy)]
pub struct ActionBarCardReq<'a> {
    kind: ActionBarCardKind,
    btn: Option<&'a ChipBtn<'a>>,
    btns: Option<&'a [ChipBtn<'a>]>,
    entity: Option<&'a EntityCardSpec<'a>>,
    inline: Option<&'a InlineSubmitRowSpec<'a>>,
}

impl<'a> ActionBarCardReq<'a> {
    pub const fn btn(btn: &'a ChipBtn<'a>) -> Self {
        Self {
            kind: ActionBarCardKind::Btn,
            btn: Some(btn),
            btns: None,
            entity: None,
            inline: None,
        }
    }

    pub const fn btn_strip(btns: &'a [ChipBtn<'a>]) -> Self {
        Self {
            kind: ActionBarCardKind::BtnStrip,
            btn: None,
            btns: Some(btns),
            entity: None,
            inline: None,
        }
    }

    pub const fn entity_card(spec: &'a EntityCardSpec<'a>) -> Self {
        Self {
            kind: ActionBarCardKind::EntityCard,
            btn: None,
            btns: None,
            entity: Some(spec),
            inline: None,
        }
    }

    pub const fn inline_submit_row(spec: &'a InlineSubmitRowSpec<'a>) -> Self {
        Self {
            kind: ActionBarCardKind::InlineSubmitRow,
            btn: None,
            btns: None,
            entity: None,
            inline: Some(spec),
        }
    }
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

pub const CHIP_CHAIN_UI_V2_ACTION_BAR_CARD_CHIP: ChipChainSpec<2> = ChipChainSpec::new(
    "UiV2ActionBarCardChip",
    "action_bar_card_req",
    "action_bar_card_html",
    [
        ChipStepSpec::new("ui_l0_view_guard", "action_bar_card_req", "validated_action_bar_card", Effect::Pure),
        ChipStepSpec::new("ui_l0_dom_projection", "validated_action_bar_card", "action_bar_card_html", Effect::Pure),
    ],
);

pub fn ui_v2_action_bar_card_chip<'a>() -> impl CompositeChip<UiV2ChipPolicyTable, ActionBarCardReq<'a>, String> {
    Chain2::new(
        &CHIP_CHAIN_UI_V2_ACTION_BAR_CARD_CHIP,
        ui_l0_view_guard,
        ui_l0_dom_projection,
    )
}

fn run_ac(req: ActionBarCardReq<'_>) -> String {
    ui_v2_action_bar_card_chip().run(&UI_V2_CHIP_POLICY_TABLE, req).unwrap_or_default()
}

pub fn render_chip_btn(btn: &ChipBtn<'_>) -> String { run_ac(ActionBarCardReq::btn(btn)) }
pub fn render_chip_btn_strip(btns: &[ChipBtn<'_>]) -> String { run_ac(ActionBarCardReq::btn_strip(btns)) }
pub fn render_entity_action_card(spec: &EntityCardSpec<'_>) -> String { run_ac(ActionBarCardReq::entity_card(spec)) }
pub fn render_inline_input_submit_row(spec: &InlineSubmitRowSpec<'_>) -> String { run_ac(ActionBarCardReq::inline_submit_row(spec)) }

fn push_btn_html(out: &mut String, btn: &ChipBtn<'_>) {
    let cls = mux::mux2(btn.danger, "chip-btn is-danger", "chip-btn");
    let st = mux::mux2(
        btn.primary,
        r#" style="background:var(--text);color:var(--bg);font-weight:650;""#,
        "",
    );
    out.push_str(&format!(r#"<button type="button" class="{cls}"{st} {}="{}""#, escape_html(btn.attr1.0), escape_html(btn.attr1.1)));
    for (k, v) in [btn.attr2, btn.attr3].into_iter().flatten() {
        out.push_str(&format!(r#" {}="{}""#, escape_html(k), escape_html(v)));
    }
    out.push_str(&format!(">{}</button>", escape_html(btn.label)));
}

fn emit_action_bar_card_html(req: ActionBarCardReq<'_>) -> String {
    mux::priority_mux_lazy(
        req,
        [
            (req.kind == ActionBarCardKind::Btn, emit_action_btn_req),
            (req.kind == ActionBarCardKind::BtnStrip, emit_action_btn_strip_req),
            (req.kind == ActionBarCardKind::EntityCard, emit_action_entity_req),
        ],
        emit_action_inline_req,
    )
}

fn emit_action_btn_req(req: ActionBarCardReq<'_>) -> String {
    mux::mux_opt_lazy(
        req.btn,
        |btn| {
            let mut o = String::with_capacity(128);
            push_btn_html(&mut o, btn);
            o
        },
        String::new,
    )
}

fn emit_action_btn_strip_req(req: ActionBarCardReq<'_>) -> String {
    mux::mux_opt_lazy(
        req.btns,
        |btns| {
            mux::mux2_lazy(
                btns.is_empty(),
                btns,
                |_| String::new(),
                |btns| {
                    let mut o = String::from(
                        r#"<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;">"#,
                    );
                    for b in btns {
                        push_btn_html(&mut o, b);
                    }
                    o.push_str("</div>");
                    o
                },
            )
        },
        String::new,
    )
}

fn render_entity_card_spec(spec: &EntityCardSpec<'_>) -> String {
    let mut o = format!(
        r#"<div class="group-box" style="padding:11px 14px;"><div style="display:flex;justify-content:space-between;align-items:center;gap:8px;"><strong style="color:var(--text);font-size:13px;">{}</strong>{}</div>"#,
        escape_html(spec.title),
        spec.right_html
    );
    o.extend(spec.subtitle.filter(|s| !s.is_empty()).map(|sub| {
        let font = mux::mux2(
            spec.mono_subtitle,
            "font-size:11.5px;color:var(--text-2);font-family:var(--font-mono);margin-top:3px;",
            "font-size:12px;color:var(--text-2);margin-top:4px;",
        );
        format!(r#"<div style="{font}">{}</div>"#, escape_html(sub))
    }));
    o.push_str(spec.extra_html);
    o.push_str(&mux::mux2_lazy(
        !spec.btns.is_empty(),
        spec.btns,
        |btns| {
            let mut buttons = String::from(
                r#"<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;">"#,
            );
            for b in btns {
                push_btn_html(&mut buttons, b);
            }
            buttons.push_str("</div>");
            buttons
        },
        |_| String::new(),
    ));
    o.push_str("</div>");
    o
}

fn emit_action_entity_req(req: ActionBarCardReq<'_>) -> String {
    mux::mux_opt_lazy(req.entity, render_entity_card_spec, String::new)
}

fn emit_action_inline_req(req: ActionBarCardReq<'_>) -> String {
    mux::mux_opt_lazy(
        req.inline,
        |spec| {
            let val_attr = mux::mux2_owned(
                spec.value.is_empty(),
                String::new(),
                format!(r#" value="{}""#, escape_html(spec.value)),
            );
            let cls = mux::mux2(spec.chip_submit, "chip-btn", "mini-pill-action");
            format!(
                r#"<div style="display:flex;gap:6px;margin-top:6px;"><input type="text" id="{}" class="mono-input" style="margin-top:0;flex:1;"{val_attr} placeholder="{}" autocomplete="off" /><button type="button" class="{cls}" {}="{}" style="background:var(--text);color:var(--bg);font-weight:650;flex-shrink:0;">{}</button></div>"#,
                escape_html(spec.input_id),
                escape_html(spec.placeholder),
                escape_html(spec.submit_attr),
                escape_html(spec.submit_val),
                escape_html(spec.submit_label)
            )
        },
        String::new,
    )
}
