//! Tier-1 Shared Micro-Chip `MC05 ToolTraceFoldChip` (`O01 + O02 + O07`).

// @chip:circuit-pure
//!
//! Renders the collapsible Agent Tool-Call Trace bar inside conversation streams (`C3`),
//! automatically mapping any kernel tool name (`read_file`, `edit_file`, `exec_command`,
//! `code.search`, `user.present`, `permission.request`, etc.) via `O02 resolve_tool_display_icon`
//! (`ha_config::TOOL_DISPLAY_TABLE`) to its bespoke `20x20` white/gray + green/red micro-icon.

use crate::icons::{render_icon_svg, resolve_tool_display_icon, DotSemantic, IconId};
use crate::micro_chips::status_semantic::render_dot_label;
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, FoldSet, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::operators::mux;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

#[derive(Clone, Copy)]
pub struct ToolTraceFoldReq<'a> {
    pub fold_key: &'a str,
    pub folds: &'a FoldSet,
    pub items: &'a [ToolTraceItem],
}
#[derive(Clone, Copy)]
pub struct ValidatedToolTraceFoldReq<'a> {
    fold_key: &'a str,
    folds: &'a FoldSet,
    items: &'a [ToolTraceItem],
}

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for ToolTraceFoldReq<'a> {
    type Output = ValidatedToolTraceFoldReq<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        Ok(ValidatedToolTraceFoldReq {
            fold_key: req.fold_key,
            folds: req.folds,
            items: req.items,
        })
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for ValidatedToolTraceFoldReq<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<String, String> {
        Ok(emit_tool_trace_fold(req.fold_key, req.folds, req.items))
    }
}

#[compile_chips(typed)]
pub fn ui_v2_tool_trace_fold_chip<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, ToolTraceFoldReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2ToolTraceFoldChip",
        "tool_trace_req",
        "tool_trace_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "tool_trace_req",
                "validated_tool_trace",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "validated_tool_trace",
                "tool_trace_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
    )
}
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolTraceItem {
    pub tool_name: String,
    pub target_summary: String,
    pub dot: DotSemantic,
    pub status_text: String,
}

/// Renders the compact summary chip cluster + expandable detail rows controlled by `FoldSet`.
pub fn render_tool_trace_fold(
    fold_key: &str,
    folds: &FoldSet,
    items: &[ToolTraceItem],
) -> String {
    ui_v2_tool_trace_fold_chip()
        .run(
            &UI_V2_CHIP_POLICY_TABLE,
            ToolTraceFoldReq {
                fold_key,
                folds,
                items,
            },
        )
        .unwrap_or_default()
}

fn emit_tool_trace_fold(
    fold_key: &str,
    folds: &FoldSet,
    items: &[ToolTraceItem],
) -> String {
    mux::mux2_lazy(
        items.is_empty(),
        (fold_key, folds, items),
        |_| String::new(),
        |(fold_key, folds, items)| emit_tool_trace_fold_non_empty(fold_key, folds, items),
    )
}

fn emit_tool_trace_fold_non_empty(
    fold_key: &str,
    folds: &FoldSet,
    items: &[ToolTraceItem],
) -> String {
    let is_open = folds.is_open(fold_key);
    let abnormal_cnt = items
        .iter()
        .filter(|it| it.dot == DotSemantic::Abnormal)
        .count();

    // Build up to 3 leading tool summary chips + trailing abnormal/all-green chip
    let mut summary_chips = String::new();
    for it in items.iter().take(3) {
        let (icon, label) = resolve_tool_display_icon(&it.tool_name);
        summary_chips.push_str(&format!(
            r#"<span class="tool-mini-chip">{}<span>{}</span></span>"#,
            render_icon_svg(icon, 14, it.dot),
            escape_html(label)
        ));
    }
    let trailing_chip = mux::priority_mux_owned(
        [
            (
                abnormal_cnt > 0,
                format!(
                    r#"<span class="tool-mini-chip" style="border-color:color-mix(in srgb, var(--text) 18%, transparent);color:var(--text);">{}<span>{abnormal_cnt} 待拍板</span></span>"#,
                    render_icon_svg(IconId::ToolGuard, 14, DotSemantic::Abnormal)
                ),
            ),
            (
                items.len() > 3,
                format!(
                    r#"<span class="tool-mini-chip">{}<span>共 {} 项正常</span></span>"#,
                    render_icon_svg(IconId::ToolAudit, 14, DotSemantic::Normal),
                    items.len()
                ),
            ),
        ],
        String::new(),
    );
    summary_chips.push_str(&trailing_chip);

    let toggle_label = mux::mux2_owned(
        is_open,
        "收起工具 ▾".to_string(),
        format!("展开 {} 项 ▸", items.len()),
    );
    let open_cls = mux::mux2(is_open, " is-open", "");

    let mut out = format!(
        r#"<section class="tool-trace-box" aria-label="Agent 工具调用轨迹"><button type="button" class="tool-trace-head" data-toggle-fold="{}" aria-expanded="{is_open}"><span class="tool-pill-cluster">{summary_chips}</span><span class="v2-fold-pill{open_cls}">{}</span></button>"#,
        escape_html(fold_key),
        escape_html(&toggle_label)
    );

    let detail_html = mux::mux2_lazy(
        is_open,
        items,
        |items| {
            let mut detail = String::from(r#"<div class="tool-trace-list">"#);
            for it in items {
                let (icon, label) = resolve_tool_display_icon(&it.tool_name);
                let icon_svg = render_icon_svg(icon, 16, it.dot);
                let status_html = render_dot_label(it.dot, &it.status_text, false);
                let target_html = (!it.target_summary.trim().is_empty())
                    .then(|| {
                        format!(
                            r#"<span class="tool-trace-code">{}</span>"#,
                            escape_html(&it.target_summary)
                        )
                    })
                    .unwrap_or_default();
                detail.push_str(&format!(
                    r#"<div class="tool-trace-row"><span style="display:inline-flex;align-items:center;gap:8px;min-width:0;">{icon_svg}<span>{}</span>{target_html}</span><span style="font-size:11px;color:var(--text-muted);flex-shrink:0;">{status_html}</span></div>"#,
                    escape_html(label)
                ));
            }
            detail.push_str("</div>");
            detail
        },
        |_| String::new(),
    );
    out.push_str(&detail_html);

    out.push_str("</section>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binds_kernel_tool_names_to_planar_icons_and_respects_fold_state() {
        let items = vec![
            ToolTraceItem {
                tool_name: "code.search".into(),
                target_summary: "crates/ha-ui/*".into(),
                dot: DotSemantic::Normal,
                status_text: "正常".into(),
            },
            ToolTraceItem {
                tool_name: "edit_file".into(),
                target_summary: "12 files".into(),
                dot: DotSemantic::Normal,
                status_text: "正常".into(),
            },
            ToolTraceItem {
                tool_name: "permission.request".into(),
                target_summary: "单二进制发布确认".into(),
                dot: DotSemantic::Abnormal,
                status_text: "待批".into(),
            },
        ];
        let mut folds = FoldSet::new();
        let closed_html = render_tool_trace_fold("trace:18", &folds, &items);
        assert!(closed_html.contains("展开 3 项"));
        assert!(closed_html.contains("1 待拍板"));
        assert!(!closed_html.contains("tool-trace-list"));

        folds.set_open("trace:18", true);
        let open_html = render_tool_trace_fold("trace:18", &folds, &items);
        assert!(open_html.contains("tool-trace-list"));
        assert!(open_html.contains(r#"data-icon="tool_search""#));
        assert!(open_html.contains(r#"data-icon="tool_edit""#));
        assert!(open_html.contains(r#"data-icon="tool_guard""#));
    }
}
