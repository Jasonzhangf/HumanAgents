//! Tier-2 Composite Surface Chip `C5 CeoPulseCkptChip` (`O12 UiCircuit2 + MC01 + MC02 + MC08`).
//!
//! Renders:
//! 1. Ticket-grouped multi-select batch approval inbox (`MC08 BatchTriageListChip`) + 1-click
//!    drill-down links to inspect any pending task before approving;
//! 2. Longitudinal 3-layer Checkpoint tree (`L3 -> L2 -> L1`) preserving abandoned-branch lessons;
//! 3. Layered `262K` Prompt Context Inspection (`System`, `Tools`, `Checkpoints`, `Live Turn` + 9-layer detail).

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::{
    render_batch_triage_list, render_count_pill, render_dot_label, render_planar_group_box,
    BatchTriageConfig, PlanarGroupRow, TriageItemRow,
};
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, BatchSelection, UiL0DomProjection,
    UiL0ViewGuard, UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use crate::store::{ApprovalInboxItem, CheckpointNodeEntry, UiV2AppStore};

pub struct CeoPulseViewModel<'a> {
    pub pulse_dot: DotSemantic,
    pub approval_items: &'a [ApprovalInboxItem],
    pub triage_rows: Vec<TriageItemRow>,
    pub selection: &'a BatchSelection,
    pub checkpoints: &'a [CheckpointNodeEntry],
    pub context_layers: &'a [(String, String)],
    pub context_layer_summary: &'a str,
    pub context_used_tokens: u32,
    pub context_limit_tokens: u32,
}

fn project_ceo_pulse_vm(store: &UiV2AppStore) -> Result<CeoPulseViewModel<'_>, String> {
    let triage_rows = store
        .approval_items
        .iter()
        .map(|it| TriageItemRow {
            id: it.id.clone(),
            tag_prefix: it.kind_tag.clone(),
            title: it.title.clone(),
            subtitle: Some(format!("{} · {}", it.project_id, it.reviewer_hint)),
            right_badge: Some(it.ticket_id.clone()),
            dot: DotSemantic::Abnormal,
        })
        .collect();

    Ok(CeoPulseViewModel {
        pulse_dot: store.ceo_pulse_dot(),
        approval_items: &store.approval_items,
        triage_rows,
        selection: &store.approval_selection,
        checkpoints: &store.checkpoints,
        context_layers: &store.context_layers,
        context_layer_summary: &store.provider_model.context_layer_summary,
        context_used_tokens: store.provider_model.context_used_tokens,
        context_limit_tokens: store.provider_model.context_limit_tokens,
    })
}

fn emit_ceo_pulse_html(vm: CeoPulseViewModel<'_>) -> Result<String, String> {
    let mut out = String::with_capacity(4400);
    let badge = if vm.triage_rows.is_empty() {
        render_count_pill("0 待审 · 全绿", DotSemantic::Normal)
    } else {
        render_count_pill(&format!("{} 待拍板", vm.triage_rows.len()), vm.pulse_dot)
    };
    out.push_str(&format!(
        r#"<div class="settings-sec-label"><span>全项目 Ticket 批量审批收件箱</span><span>{badge}</span></div>"#
    ));

    let cfg = BatchTriageConfig {
        domain_key: "approvals",
        empty_ok_message: "所有跨项目权限与门禁审批已清零，Agent 持续自治推进中",
        primary_submit_label: "一次性批准选中事项",
        secondary_reject_label: Some("批量驳回"),
        top_n_shortcut_label: None,
    };
    out.push_str(&render_batch_triage_list(&cfg, vm.selection, &vm.triage_rows));

    if !vm.approval_items.is_empty() {
        let jump_rows: Vec<PlanarGroupRow> = vm
            .approval_items
            .iter()
            .map(|it| {
                PlanarGroupRow::interactive(
                    Some((IconId::ToolAudit, DotSemantic::Abnormal)),
                    format!("{} {}", it.kind_tag, it.title),
                    Some(format!("{} · {}", it.ticket_id, it.project_id)),
                    "查看任务 ›",
                    "data-drill-task",
                    it.id.clone(),
                )
            })
            .collect();
        out.push_str(&render_planar_group_box(&jump_rows));
    }

    out.push_str(
        r#"<div class="settings-sec-label" style="margin-top:14px;"><span>纵向三层 Checkpoint 回溯树（含废弃分支教训）</span><span>L3 → L1</span></div>"#,
    );
    if vm.checkpoints.is_empty() {
        out.push_str(
            r#"<div class="group-box" style="padding:12px 14px;font-size:12.5px;color:var(--text-2);">当前活跃会话暂无已提交的 Checkpoint 存档</div>"#,
        );
    } else {
        out.push_str(r#"<div class="group-box">"#);
        for ck in vm.checkpoints {
            let dot = if ck.abandoned_branch {
                DotSemantic::Abnormal
            } else {
                DotSemantic::Normal
            };
            let ic = if ck.abandoned_branch {
                IconId::ToolGuard
            } else {
                IconId::ToolMemory
            };
            let lesson_html = match &ck.lesson_note {
                Some(note) => format!(
                    r#"<div style="margin-top:5px;font-size:11.5px;color:#d6d6d6;">{}</div>"#,
                    render_dot_label(DotSemantic::Abnormal, &format!("废弃教训：{note}"), true)
                ),
                None => String::new(),
            };
            out.push_str(&format!(
                r#"<div class="group-item is-static" style="flex-direction:column;align-items:flex-start;gap:4px;"><div style="display:flex;align-items:center;gap:8px;width:100%;">{}<strong style="color:#ffffff;font-size:13px;">{}</strong></div><div style="font-size:12.5px;color:#d6d6d6;">{}</div><div style="font-size:11.5px;color:var(--text-2);">{}</div>{lesson_html}</div>"#,
                render_icon_svg(ic, 16, dot),
                escape_html(&ck.layer_label),
                escape_html(&ck.summary),
                escape_html(&ck.detail),
            ));
        }
        out.push_str("</div>");
    }

    let used_tenths = u64::from(vm.context_used_tokens) / 100;
    let limit_k = vm.context_limit_tokens / 1000;
    out.push_str(&format!(
        r#"<div class="settings-sec-label" style="margin-top:14px;"><span>四层 / 九层 Prompt 上下文透视</span><span>{limit_k}K 预算</span></div>"#
    ));
    let mut ctx_rows = vec![
        PlanarGroupRow::static_kv(
            "总窗口占用",
            format!(
                "{}.{}K / {limit_k}K tokens",
                used_tenths / 10,
                used_tenths % 10
            ),
            DotSemantic::Normal,
        ),
        PlanarGroupRow::static_kv(
            "四层结构配比",
            vm.context_layer_summary.to_string(),
            DotSemantic::None,
        ),
    ];
    for (lname, ltok) in vm.context_layers {
        ctx_rows.push(PlanarGroupRow::static_kv(
            lname.clone(),
            ltok.clone(),
            DotSemantic::Normal,
        ));
    }
    ctx_rows.push(PlanarGroupRow::interactive(
        Some((IconId::ActRerun, DotSemantic::Normal)),
        "立即执行 /compact 归档压缩",
        Some("将当前轮对话提纯写入 L3 Checkpoint".to_string()),
        "压缩 ›",
        "data-slash-cmd",
        "/compact",
    ));
    out.push_str(&render_planar_group_box(&ctx_rows));
    Ok(out)
}

#[derive(Clone, Copy)]
pub struct CeoPulseCircuitReq<'a>(pub &'a UiV2AppStore);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for CeoPulseCircuitReq<'a> {
    type Output = CeoPulseViewModel<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        project_ceo_pulse_vm(req.0)
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for CeoPulseViewModel<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, vm: Self) -> Result<String, String> {
        emit_ceo_pulse_html(vm)
    }
}

#[compile_chips(typed)]
pub fn ui_v2_ceo_pulse_ckpt_circuit<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, CeoPulseCircuitReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2CeoPulseCkptCircuit",
        "ui_v2_store_ref",
        "ceo_pulse_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "ui_v2_store_ref",
                "ceo_pulse_vm",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "ceo_pulse_vm",
                "ceo_pulse_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
    )
}

pub fn render_ceo_pulse_ckpt_chip(store: &UiV2AppStore) -> Result<String, String> {
    ui_v2_ceo_pulse_ckpt_circuit().run(&UI_V2_CHIP_POLICY_TABLE, CeoPulseCircuitReq(store))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_ticket_batch_approvals_three_layer_checkpoint_tree_and_abandoned_lessons() {
        let store = UiV2AppStore::new(392);
        let html = render_ceo_pulse_ckpt_chip(&store).unwrap();
        assert!(html.contains("TKT-204"));
        assert!(html.contains("一次性批准选中事项"));
        assert!(html.contains("L2 · 已废弃分支"));
        assert!(html.contains("废弃教训"));
        assert!(html.contains("Prompt 上下文透视"));
        assert!(!html.contains("3b82f6"));
    }
}
