//! Tier-1 Shared Micro-Chip `MC02 PlanarGroupListChip` (`O01 + O02 + MC01`).

// @chip:circuit-pure
//!
//! Renders Codex-style matte dark rounded `.group-box` lists of `.group-item` rows.
//! Reused across Left Space Index (`C2`), Composer Injection (`C4`), CEO Pulse (`C5`),
//! Members / Patrol / Overview / Stats (`C6`), and Dual-Layer System Settings (`C7`).

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::status_semantic::render_dot_label;
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::operators::mux;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

#[derive(Clone, Copy)]
pub struct PlanarGroupListReq<'a>(pub &'a [PlanarGroupRow]);
#[derive(Clone, Copy)]
pub struct ValidatedPlanarGroupListReq<'a>(&'a [PlanarGroupRow]);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for PlanarGroupListReq<'a> {
    type Output = ValidatedPlanarGroupListReq<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        Ok(ValidatedPlanarGroupListReq(req.0))
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for ValidatedPlanarGroupListReq<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<String, String> {
        Ok(emit_planar_group_box(req.0))
    }
}

#[compile_chips(typed)]
pub fn ui_v2_planar_group_list_chip<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, PlanarGroupListReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2PlanarGroupListChip",
        "planar_group_req",
        "planar_group_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "planar_group_req",
                "validated_planar_group",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "validated_planar_group",
                "planar_group_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
    )
}

#[derive(Debug, Clone)]
pub struct PlanarGroupRow {
    pub leading_icon: Option<(IconId, DotSemantic)>,
    pub title: String,
    pub subtitle: Option<String>,
    pub trailing_text: Option<String>,
    pub trailing_dot: DotSemantic,
    /// Optional DOM action attribute `(attr_name, attr_value)` — when `Some`, renders `<button class="group-item">`;
    /// when `None`, renders `<div class="group-item is-static">`.
    pub action_attr: Option<(String, String)>,
    pub highlighted: bool,
}

impl PlanarGroupRow {
    pub fn static_kv(title: impl Into<String>, trailing: impl Into<String>, dot: DotSemantic) -> Self {
        Self {
            leading_icon: None,
            title: title.into(),
            subtitle: None,
            trailing_text: Some(trailing.into()),
            trailing_dot: dot,
            action_attr: None,
            highlighted: false,
        }
    }

    pub fn interactive(
        icon: Option<(IconId, DotSemantic)>,
        title: impl Into<String>,
        subtitle: Option<String>,
        trailing: impl Into<String>,
        attr_name: impl Into<String>,
        attr_val: impl Into<String>,
    ) -> Self {
        Self {
            leading_icon: icon,
            title: title.into(),
            subtitle,
            trailing_text: Some(trailing.into()),
            trailing_dot: DotSemantic::None,
            action_attr: Some((attr_name.into(), attr_val.into())),
            highlighted: false,
        }
    }
}

/// Renders a `.group-box` rounded container holding one or more `PlanarGroupRow` items.
pub fn render_planar_group_box(rows: &[PlanarGroupRow]) -> String {
    ui_v2_planar_group_list_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, PlanarGroupListReq(rows))
        .unwrap_or_default()
}

fn emit_planar_group_box(rows: &[PlanarGroupRow]) -> String {
    mux::mux2_lazy(
        rows.is_empty(),
        rows,
        |_| String::new(),
        |rows| emit_planar_group_box_non_empty(rows),
    )
}

fn emit_planar_group_box_non_empty(rows: &[PlanarGroupRow]) -> String {
    let mut out = String::with_capacity(rows.len() * 220 + 48);
    out.push_str(r#"<div class="group-box">"#);
    for row in rows {
        out.push_str(&render_single_group_row(row));
    }
    out.push_str("</div>");
    out
}

fn render_single_group_row(row: &PlanarGroupRow) -> String {
    let icon_part = row
        .leading_icon
        .map(|(ic, dot)| render_icon_svg(ic, 18, dot))
        .unwrap_or_default();
    let title_html = escape_html(&row.title);
    let sub_html = row
        .subtitle
        .as_deref()
        .filter(|sub| !sub.trim().is_empty())
        .map(|sub| {
            format!(
                r#"<div class="group-item-sub">{}</div>"#,
                escape_html(sub)
            )
        })
        .unwrap_or_default();

    let left_block = mux::mux2_owned(
        icon_part.is_empty(),
        format!(r#"<div class="group-item-lead"><div class="group-item-title">{title_html}</div>{sub_html}</div>"#),
        format!(
            r#"<div class="group-item-lead has-icon">{icon_part}<div class="group-item-text"><div class="group-item-title">{title_html}</div>{sub_html}</div></div>"#
        ),
    );

    let right_block = row
        .trailing_text
        .as_deref()
        .filter(|tr| !tr.is_empty())
        .map(|tr| {
            let inner = render_dot_label(row.trailing_dot, tr, false);
            format!(r#"<span class="group-item-trail">{inner}</span>"#)
        })
        .unwrap_or_default();

    let bg_style = mux::mux2(
        row.highlighted,
        r#" style="background:var(--surface-raised);""#,
        "",
    );

    row.action_attr
        .as_ref()
        .map(|(attr_k, attr_v)| {
            let k = escape_html(attr_k);
            let v = escape_html(attr_v);
            format!(
                r#"<button type="button" class="group-item"{bg_style} {k}="{v}">{left_block}{right_block}</button>"#
            )
        })
        .unwrap_or_else(|| {
            format!(r#"<div class="group-item is-static"{bg_style}>{left_block}{right_block}</div>"#)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_static_and_interactive_planar_group_rows() {
        let rows = vec![
            PlanarGroupRow::static_kv("完全磁盘访问 (TCC)", "已授权", DotSemantic::Normal),
            PlanarGroupRow::interactive(
                Some((IconId::SysAccount, DotSemantic::Normal)),
                "登录账号：fanzhang",
                Some("ZTerm 统一认证正常".into()),
                "切换 ›",
                "data-ui-act",
                "switch-account",
            ),
        ];
        let html = render_planar_group_box(&rows);
        assert!(html.contains(r#"class="group-box""#));
        assert!(html.contains("group-item is-static"));
        assert!(html.contains(r#"class="group-item-lead""#));
        assert!(html.contains(r#"class="group-item-trail""#));
        assert!(!html.contains("flex-shrink:0"));
        assert!(html.contains(r#"data-ui-act="switch-account""#));
        assert!(html.contains("status-dot is-ok"));
    }
}
