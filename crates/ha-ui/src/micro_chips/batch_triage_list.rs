//! Tier-1 Shared Micro-Chip `MC08 BatchTriageListChip` (`O01 + O02 + O07`).

// @chip:circuit-pure
//!
//! Parameterized multi-select batch triage micro-chip shared across 3 distinct surfaces:
//! 1. CEO Global Approval Inbox (`C5` — grouped by Ticket, multi-check, submit once),
//! 2. Project Bugs / Features Ledger (`C6` — `P0 -> P3` Top-5 one-tap select & batch dispatch),
//! 3. Global Memory Center (`C6` — independent `Reviewer` verdict badge + batch approve/reject).

use crate::icons::DotSemantic;
use crate::micro_chips::status_semantic::render_dot_label;
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, BatchSelection, UiL0DomProjection,
    UiL0ViewGuard, UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::operators::mux;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

#[derive(Clone, Copy)]
pub struct BatchTriageListReq<'a> {
    pub cfg: &'a BatchTriageConfig<'a>,
    pub selection: &'a BatchSelection,
    pub items: &'a [TriageItemRow],
}
#[derive(Clone, Copy)]
pub struct ValidatedBatchTriageListReq<'a> {
    cfg: &'a BatchTriageConfig<'a>,
    selection: &'a BatchSelection,
    items: &'a [TriageItemRow],
}

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for BatchTriageListReq<'a> {
    type Output = ValidatedBatchTriageListReq<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        Ok(ValidatedBatchTriageListReq {
            cfg: req.cfg,
            selection: req.selection,
            items: req.items,
        })
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for ValidatedBatchTriageListReq<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<String, String> {
        Ok(emit_batch_triage_list(req.cfg, req.selection, req.items))
    }
}

#[compile_chips(typed)]
pub fn ui_v2_batch_triage_list_chip<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, BatchTriageListReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2BatchTriageListChip",
        "batch_triage_req",
        "batch_triage_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "batch_triage_req",
                "validated_batch_triage",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "validated_batch_triage",
                "batch_triage_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
    )
}

#[derive(Debug, Clone)]
pub struct TriageItemRow {
    pub id: String,
    pub tag_prefix: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub right_badge: Option<String>,
    pub dot: DotSemantic,
}

#[derive(Debug, Clone)]
pub struct BatchTriageConfig<'a> {
    pub domain_key: &'a str,
    pub empty_ok_message: &'a str,
    pub primary_submit_label: &'a str,
    pub secondary_reject_label: Option<&'a str>,
    pub top_n_shortcut_label: Option<&'a str>,
    /// When true, render the primary/reject action bar above the item list.
    pub submit_before_list: bool,
    /// Optional forced re-dispatch action (currently used by the Bugs batch bar).
    pub force_submit_label: Option<&'a str>,
}

/// Renders a multi-checkbox triage card group synchronized with `BatchSelection`.
pub fn render_batch_triage_list<'a>(
    cfg: &'a BatchTriageConfig<'a>,
    selection: &'a BatchSelection,
    items: &'a [TriageItemRow],
) -> String {
    ui_v2_batch_triage_list_chip()
        .run(
            &UI_V2_CHIP_POLICY_TABLE,
            BatchTriageListReq {
                cfg,
                selection,
                items,
            },
        )
        .unwrap_or_default()
}

fn emit_batch_triage_list(
    cfg: &BatchTriageConfig<'_>,
    selection: &BatchSelection,
    items: &[TriageItemRow],
) -> String {
    let dom = escape_html(cfg.domain_key);
    mux::mux2_lazy(
        items.is_empty(),
        (cfg, selection, items, dom),
        |(cfg, _, _, _dom)| {
            format!(
                r#"<div class="group-box" style="padding:13px;color:var(--text);font-size:13px;">{}</div>"#,
                render_dot_label(DotSemantic::Normal, cfg.empty_ok_message, true)
            )
        },
        |(cfg, selection, items, dom)| emit_batch_triage_list_rows(cfg, selection, items, &dom),
    )
}

fn emit_batch_triage_list_rows(
    cfg: &BatchTriageConfig<'_>,
    selection: &BatchSelection,
    items: &[TriageItemRow],
    dom: &str,
) -> String {
    let mut out = String::with_capacity(items.len() * 260 + 200);
    out.extend(cfg.top_n_shortcut_label.map(|top_lbl| {
        format!(
            r#"<div style="display:flex;justify-content:space-between;align-items:center;margin:6px 0 8px;"><button type="button" class="chip-btn" data-triage-top5="{dom}">{}</button><span style="font-size:11.5px;color:var(--text-3);">已选 {} 项</span></div>"#,
            escape_html(top_lbl),
            selection.len()
        )
    }));

    let reject_btn = cfg
        .secondary_reject_label
        .map(|rej| {
            format!(
                r#"<button type="button" class="mini-pill-action" data-triage-reject="{dom}" style="height:34px;color:var(--text-muted);">{}</button>"#,
                escape_html(rej)
            )
        })
        .unwrap_or_default();
    let force_btn = cfg
        .force_submit_label
        .map(|lbl| {
            format!(
                r#"<button type="button" class="mini-pill-action" data-triage-force="{dom}" style="height:34px;color:var(--text);border-color:color-mix(in srgb, var(--text) 26%, transparent);">{}</button>"#,
                escape_html(lbl)
            )
        })
        .unwrap_or_default();
    let submit_controls = format!(
        r#"<div style="padding:10px 14px;display:flex;gap:8px;flex-wrap:wrap;"><button type="button" class="mini-pill-action" data-triage-submit="{dom}" style="flex:1;min-width:180px;background:var(--text);color:var(--bg);height:34px;font-weight:650;">{}</button>{force_btn}{reject_btn}</div>"#,
        escape_html(cfg.primary_submit_label)
    );
    out.push_str(&mux::mux2_owned(
        cfg.submit_before_list,
        format!(r#"<div class="group-box" style="margin-bottom:8px;">{submit_controls}</div>"#),
        String::new(),
    ));
    out.push_str(r#"<div class="group-box">"#);
    for it in items {
        let checked_attr = mux::mux2(selection.contains(&it.id), " checked", "");
        let sub_html = it
            .subtitle
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| {
                format!(
                    r#"<div style="font-size:11.5px;color:var(--text-muted);margin-top:3px;">{}</div>"#,
                    render_dot_label(DotSemantic::Normal, s, false)
                )
            })
            .unwrap_or_default();
        let badge_html = it
            .right_badge
            .as_deref()
            .filter(|b| !b.is_empty())
            .map(|b| format!(r#"<span class="kind-micro-tag">{}</span>"#, escape_html(b)))
            .unwrap_or_default();
        let dot_lead = mux::mux2_owned(
            it.dot == DotSemantic::None,
            String::new(),
            format!(
                r#"<span class="{}" style="margin-right:5px;"></span>"#,
                it.dot.css_dot_class()
            ),
        );
        out.push_str(&format!(
            r#"<label class="group-item"><span style="display:flex;gap:9px;align-items:flex-start;min-width:0;"><input type="checkbox"{checked_attr} data-triage-chk="{dom}:{}" style="margin-top:3px;" /><span style="min-width:0;"><span>{dot_lead}<strong>{}</strong> {}</span>{sub_html}</span></span>{badge_html}</label>"#,
            escape_html(&it.id),
            escape_html(&it.tag_prefix),
            escape_html(&it.title),
        ));
    }

    out.push_str(&mux::mux2_owned(
        !cfg.submit_before_list,
        submit_controls,
        String::new(),
    ));
    out.push_str("</div>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_empty_green_state_and_checked_batch_triage_rows() {
        let cfg = BatchTriageConfig {
            domain_key: "approvals",
            empty_ok_message: "所有待审事项已清零",
            primary_submit_label: "一次性批准选中项",
            secondary_reject_label: Some("驳回"),
            top_n_shortcut_label: Some("选中前 5 项"),
            submit_before_list: false,
            force_submit_label: None,
        };
        let mut sel = BatchSelection::new();
        assert!(render_batch_triage_list(&cfg, &sel, &[]).contains("所有待审事项已清零"));

        sel.toggle("ap-1");
        let rows = vec![TriageItemRow {
            id: "ap-1".into(),
            tag_prefix: "[权限申请]".into(),
            title: "写入 crates/ha-ui".into(),
            subtitle: Some("Reviewer 建议通过".into()),
            right_badge: Some("TKT-204".into()),
            dot: DotSemantic::Abnormal,
        }];
        let html = render_batch_triage_list(&cfg, &sel, &rows);
        assert!(html.contains(r#"checked data-triage-chk="approvals:ap-1""#));
        assert!(html.contains(r#"data-triage-submit="approvals""#));
        assert!(html.contains("已选 1 项"));
    }
}
