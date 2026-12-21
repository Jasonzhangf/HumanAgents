//! Tier-2 Composite Surface Chip `C5 CeoPulseCkptChip` (`O12 UiCircuit2 + MC01 + MC02 + MC08`).
//!
//! Renders:
//! 1. Ticket-grouped multi-select batch approval inbox (`MC08 BatchTriageListChip`) + 1-click
//!    drill-down links to inspect any pending task before approving;
//! 2. Longitudinal 3-layer Checkpoint tree (`L3 -> L2 -> L1`) preserving abandoned-branch lessons;
//! 3. Layered `262K` Prompt Context Inspection (`System`, `Tools`, `Checkpoints`, `Live Turn` + 9-layer detail).

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::{
    render_batch_triage_list, render_count_pill, render_dot_label, render_empty_group_notice,
    render_planar_group_box, render_sec_label_raw, render_sec_label_spaced, BatchTriageConfig,
    PlanarGroupRow, TriageItemRow,
};
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, BatchSelection, PrimaryScene,
    UiL0DomProjection, UiL0ViewGuard, UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use crate::store::{CheckpointNodeEntry, UiV2AppStore};

pub struct CeoPulseViewModel<'a> {
    pub scene: PrimaryScene,
    pub section_heading: String,
    pub empty_ok_message: String,
    pub pulse_dot: DotSemantic,
    pub triage_rows: Vec<TriageItemRow>,
    pub jump_rows: Vec<PlanarGroupRow>,
    pub other_project_rows: Vec<PlanarGroupRow>,
    pub selection: &'a BatchSelection,
    pub checkpoints: &'a [CheckpointNodeEntry],
    pub context_layers: &'a [(String, String)],
    pub context_layer_summary: &'a str,
    pub context_used_tokens: u32,
    pub context_limit_tokens: u32,
}

fn project_ceo_pulse_vm(store: &UiV2AppStore) -> Result<CeoPulseViewModel<'_>, String> {
    let scoped = store.active_scene_approvals();
    let mut triage_rows = Vec::with_capacity(scoped.len());
    let mut jump_rows = Vec::with_capacity(scoped.len());
    for it in &scoped {
        let proj_name = if !it.project_name.trim().is_empty() {
            it.project_name.clone()
        } else {
            store.project_display_name(Some(&it.project_id), None)
        };
        triage_rows.push(TriageItemRow {
            id: it.id.clone(),
            tag_prefix: it.kind_tag.clone(),
            title: it.title.clone(),
            subtitle: Some(format!("{proj_name} · {}", it.reviewer_hint)),
            right_badge: Some(it.ticket_id.clone()),
            dot: DotSemantic::Abnormal,
        });
        jump_rows.push(PlanarGroupRow::interactive(
            Some((IconId::ToolAudit, DotSemantic::Abnormal)),
            format!("{} {}", it.kind_tag, it.title),
            Some(format!("{} · {proj_name}", it.ticket_id)),
            "查看任务 ›",
            "data-drill-task",
            it.id.clone(),
        ));
    }

    let mut other_project_rows = Vec::new();
    if store.scene == PrimaryScene::CeoOriginHome {
        let mut by_proj: std::collections::BTreeMap<String, (String, usize)> =
            std::collections::BTreeMap::new();
        for it in store.non_ceo_project_approvals() {
            let pname = if !it.project_name.trim().is_empty() {
                it.project_name.clone()
            } else {
                store.project_display_name(Some(&it.project_id), None)
            };
            let entry = by_proj.entry(it.project_id.clone()).or_insert((pname, 0));
            entry.1 = entry.1.saturating_add(1);
        }
        for (pid, (pname, cnt)) in by_proj {
            other_project_rows.push(PlanarGroupRow::interactive(
                Some((IconId::ToolAudit, DotSemantic::Abnormal)),
                pname,
                Some(format!("{cnt} 项归属原项目待审批")),
                "前往原项目处理 ›",
                "data-select-project",
                pid,
            ));
        }
    }

    let (section_heading, empty_ok_message) = if store.scene == PrimaryScene::ProjectExplicitSession
    {
        let pname = store.project_display_name(Some(&store.active_project_id), None);
        (
            format!("当前项目待审批（{pname}）"),
            "当前项目暂无待人工拍板事项".to_string(),
        )
    } else {
        (
            "全局总控自身待审批".to_string(),
            "全局总控自身暂无待拍板事项".to_string(),
        )
    };
    let pulse_dot = if !triage_rows.is_empty() {
        DotSemantic::Abnormal
    } else if store.scene == PrimaryScene::ProjectExplicitSession {
        DotSemantic::Normal
    } else {
        store.ceo_pulse_dot()
    };

    Ok(CeoPulseViewModel {
        scene: store.scene,
        section_heading,
        empty_ok_message,
        pulse_dot,
        triage_rows,
        jump_rows,
        other_project_rows,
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
    out.push_str(&render_sec_label_raw(&vm.section_heading, &badge));

    let cfg = BatchTriageConfig {
        domain_key: "approvals",
        empty_ok_message: &vm.empty_ok_message,
        primary_submit_label: "一次性批准选中事项",
        secondary_reject_label: Some("批量驳回"),
        top_n_shortcut_label: None,
    };
    out.push_str(&render_batch_triage_list(&cfg, vm.selection, &vm.triage_rows));

    if !vm.jump_rows.is_empty() {
        out.push_str(&render_planar_group_box(&vm.jump_rows));
    }

    if vm.scene == PrimaryScene::CeoOriginHome && !vm.other_project_rows.is_empty() {
        out.push_str(&render_sec_label_spaced(
            "各项目待审批汇总投影（归属原项目）",
            "只读投影",
            14,
        ));
        out.push_str(&render_planar_group_box(&vm.other_project_rows));
    }

    out.push_str(&render_sec_label_spaced(
        "纵向三层 Checkpoint 回溯树（含废弃分支教训）",
        "L3 → L1",
        14,
    ));
    if vm.checkpoints.is_empty() {
        out.push_str(&render_empty_group_notice("当前活跃会话暂无已提交的 Checkpoint 存档"));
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
    out.push_str(&render_sec_label_spaced("四层 / 九层 Prompt 上下文透视", &format!("{limit_k}K 预算"), 14));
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
        let mut store = UiV2AppStore::new(392);
        let ceo_html = render_ceo_pulse_ckpt_chip(&store).unwrap();
        assert!(ceo_html.contains("各项目待审批汇总投影"));
        assert!(ceo_html.contains("HumanAgent"));
        assert!(!ceo_html.contains("TKT-204"));

        store
            .apply_action(crate::store::UiV2Action::SelectProject {
                project_id: "humanagent".into(),
            })
            .unwrap();
        let html = render_ceo_pulse_ckpt_chip(&store).unwrap();
        assert!(html.contains("TKT-204"));
        assert!(html.contains("一次性批准选中事项"));
        assert!(html.contains("L2 · 已废弃分支"));
        assert!(html.contains("废弃教训"));
        assert!(html.contains("Prompt 上下文透视"));
        assert!(!html.contains("3b82f6"));
    }

    #[test]
    fn non_ceo_project_approval_stays_in_project_and_never_turns_ceo_badge_red() {
        let mut store = UiV2AppStore::new(392);
        // Grab a seed TaskSnapshot template before clearing sse_store, then simulate a real
        // project-native `ask.user` task whose dormant `escalation_chain` includes `global:ceo`.
        let mut zterm_task = store
            .sse_store
            .tasks()
            .values()
            .next()
            .expect("seed task template")
            .clone();
        zterm_task.task_id = "t-zterm-ap-1".to_string();
        zterm_task.title = "ZTerm 申请访问本机目录".to_string();
        zterm_task.project_id = Some("zterm".to_string());
        zterm_task.agent_key = Some("zterm:explicit".to_string());
        zterm_task.creator_id = Some("user".to_string());
        zterm_task.current_owner = Some("zterm:explicit".to_string());
        zterm_task.status = ha_types::TaskStatus::Waiting;
        zterm_task.pending_approval = Some(ha_types::PendingApproval {
            approval_id: "ap-zterm-1".to_string(),
            kind: ha_types::ApprovalKind::Permission,
            reason: "需要读取构建产物".to_string(),
            requested_by: "zterm:explicit".to_string(),
            origin_initiator: "zterm:explicit".to_string(),
            current_approver: "human".to_string(),
            escalation_chain: vec![
                "zterm:explicit".to_string(),
                "global:ceo".to_string(),
                "human".to_string(),
            ],
            requires_human: true,
            blocked_capability: None,
            created_at: "2026-12-20T00:00:00Z".to_string(),
        });
        store.sse_store = crate::ops::SseDeltaStore::new();
        store.sse_store.upsert_task_snapshot(Some(10), zterm_task);
        store.approval_items = vec![crate::store::ApprovalInboxItem {
            id: "t-zterm-ap-1".to_string(),
            ticket_id: "TKT-901".to_string(),
            project_id: "zterm".to_string(),
            project_name: "ZTerm 跨机终端".to_string(),
            issued_by: "zterm:explicit".to_string(),
            origin_initiator: "zterm:explicit".to_string(),
            is_ceo_initiated: false,
            kind_tag: "[权限审批]".to_string(),
            title: "ZTerm 申请访问本机目录".to_string(),
            reason: "需要读取构建产物".to_string(),
            options: vec!["允许一次".to_string(), "拒绝".to_string()],
            reviewer_hint: "ZTerm · 交互 Agent".to_string(),
        }];
        store.approval_selection.clear();
        store.approval_selection.toggle("t-zterm-ap-1");

        // On CEO home: CEO is NOT abnormal, badge has no `CEO · 1`, drawer shows project navigation.
        assert_eq!(store.ceo_pending_approval_count(), 0);
        assert_eq!(store.ceo_pulse_dot(), DotSemantic::Normal);
        let ceo_shell = crate::chips::render_app_shell_chip(&store).unwrap();
        assert!(!ceo_shell.contains("CEO · 1"));
        let ceo_drawer = render_ceo_pulse_ckpt_chip(&store).unwrap();
        assert!(ceo_drawer.contains("全局总控自身暂无待拍板事项"));
        assert!(ceo_drawer.contains("各项目待审批汇总投影"));
        assert!(ceo_drawer.contains("ZTerm 跨机终端"));

        // Inside `zterm` project: top bar shows `待审批 · 1`, inline card renders in stream!
        store
            .apply_action(crate::store::UiV2Action::SelectProject {
                project_id: "zterm".to_string(),
            })
            .unwrap();
        let proj_shell = crate::chips::render_app_shell_chip(&store).unwrap();
        assert!(proj_shell.contains("待审批 · 1"));
        assert!(proj_shell.contains("ha-inline-scene-approvals"));
        assert!(proj_shell.contains("ZTerm 申请访问本机目录"));
        assert!(proj_shell.contains("需要读取构建产物"));
        assert!(proj_shell.contains("允许一次"));
        assert!(!proj_shell.contains("CEO · 1"));

        // Drawer inside `zterm` shows current project's approval directly.
        let proj_drawer = render_ceo_pulse_ckpt_chip(&store).unwrap();
        assert!(proj_drawer.contains("当前项目待审批（ZTerm 跨机终端）"));
        assert!(proj_drawer.contains("TKT-901"));
    }
}
