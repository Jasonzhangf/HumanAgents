//! Tier-2 Composite Surface Chip `C5 CeoPulseCkptChip` (`O12 UiCircuit2 + MC01 + MC02 + MC08`).
//!
//! Unifies `ceo-floating-ball.js`, `ceo-fab-chips.js`, `approval-inbox.js`,
//! `session-checkpoint-drawer.js`, `checkpoint-view.js`, and `debug-pane.js`:
//! 1. Ticket-grouped multi-select batch approval inbox (`MC08 BatchTriageListChip`);
//! 2. Longitudinal 3-layer Checkpoint tree (`L3 -> L2 -> L1`), explicitly preserving
//!    abandoned-branch failure lessons (`abandoned_branch = true`) so agents never repeat dead ends;
//! 3. 4-layer `262K` Prompt Context Inspection (`System`, `Hot Tools`, `Checkpoints`, `Live Turn`).

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::{
    render_batch_triage_list, render_count_pill, render_dot_label, render_planar_group_box,
    BatchTriageConfig, PlanarGroupRow, TriageItemRow,
};
use crate::ops::{escape_html, BatchSelection};
use crate::store::{CheckpointNodeEntry, UiV2AppStore};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

pub struct CeoPulseViewModel<'a> {
    pub pulse_dot: DotSemantic,
    pub triage_rows: Vec<TriageItemRow>,
    pub selection: &'a BatchSelection,
    pub checkpoints: &'a [CheckpointNodeEntry],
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
        triage_rows,
        selection: &store.approval_selection,
        checkpoints: &store.checkpoints,
        context_layer_summary: &store.provider_model.context_layer_summary,
        context_used_tokens: store.provider_model.context_used_tokens,
        context_limit_tokens: store.provider_model.context_limit_tokens,
    })
}

fn emit_ceo_pulse_html(vm: CeoPulseViewModel<'_>) -> Result<String, String> {
    let mut out = String::with_capacity(3800);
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

    // Longitudinal 3-layer Checkpoint tree with abandoned-branch failure lessons
    out.push_str(
        r#"<div class="settings-sec-label" style="margin-top:14px;"><span>纵向三层 Checkpoint 回溯树（含废弃分支教训）</span><span>L3 → L1</span></div><div class="group-box">"#,
    );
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
            r#"<div class="group-item is-static" style="flex-direction:column;align-items:flex-start;gap:4px;"><div style="display:flex;align-items:center;gap:8px;width:100%;">{}<strong style="color:#ffffff;font-size:13px;">{}</strong></div><div style="font-size:12.5px;color:#d6d6d6;">{}</div><div style="font-size:11.5px;color:var(--text-3);">{}</div>{lesson_html}</div>"#,
            render_icon_svg(ic, 16, dot),
            escape_html(&ck.layer_label),
            escape_html(&ck.summary),
            escape_html(&ck.detail),
        ));
    }
    out.push_str("</div>");

    // 4-Layer Prompt Context Breakdown (`MC02`)
    let used_k = f64::from(vm.context_used_tokens) / 1000.0;
    let limit_k = vm.context_limit_tokens / 1000;
    out.push_str(
        r#"<div class="settings-sec-label" style="margin-top:14px;"><span>四层 Prompt 上下文透视</span><span>262K 预算</span></div>"#,
    );
    let ctx_rows = vec![
        PlanarGroupRow::static_kv(
            "总窗口占用",
            format!("{used_k:.1}K / {limit_k}K tokens"),
            DotSemantic::Normal,
        ),
        PlanarGroupRow::static_kv(
            "四层结构配比",
            vm.context_layer_summary.to_string(),
            DotSemantic::None,
        ),
        PlanarGroupRow::interactive(
            Some((IconId::ActRerun, DotSemantic::Normal)),
            "立即执行 /compact 归档压缩",
            Some("将当前轮对话提纯写入 L3 Checkpoint".to_string()),
            "压缩 ›",
            "data-slash-cmd",
            "/compact",
        ),
    ];
    out.push_str(&render_planar_group_box(&ctx_rows));
    Ok(out)
}

fn step_pulse_dot(store: &UiV2AppStore, _req: ()) -> Result<DotSemantic, String> {
    Ok(store.ceo_pulse_dot())
}

fn step_pulse_html(store: &UiV2AppStore, _dot: DotSemantic) -> Result<String, String> {
    let vm = project_ceo_pulse_vm(store)?;
    emit_ceo_pulse_html(vm)
}

/// Netlist-registered `UiV2CeoPulseCkptCircuit` (`StaticChain::bind_chips`).
#[appsdk_chip_compiler::compile_chips(typed)]
pub fn ui_v2_ceo_pulse_ckpt_circuit() -> impl CompositeChip<UiV2AppStore, (), String> {
    StaticChain::bind_chips(
        "UiV2CeoPulseCkptCircuit",
        "ceo_pulse_req",
        "ceo_pulse_html",
        [
            Chip::new(
                "C5EvaluateCeoPulse",
                "ceo_pulse_req",
                "evaluated_ceo_pulse_dot",
                Effect::Pure,
                step_pulse_dot,
            ),
            Chip::new(
                "C5EmitPulseHtml",
                "evaluated_ceo_pulse_dot",
                "ceo_pulse_html",
                Effect::Pure,
                step_pulse_html,
            ),
        ],
    )
}

/// Renders `C5 CeoPulseCkptChip` via `UiV2CeoPulseCkptCircuit`.
pub fn render_ceo_pulse_ckpt_chip(store: &UiV2AppStore) -> Result<String, String> {
    ui_v2_ceo_pulse_ckpt_circuit().run(store, ())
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
        assert!(html.contains("四层 Prompt 上下文透视"));
        assert!(!html.contains("3b82f6"));
    }
}
