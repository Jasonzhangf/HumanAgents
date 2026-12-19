//! Tier-2 Composite Surface Chip `C2 SpaceIndexChip` (`O12 UiCircuit2 + MC01 + MC02`).
//!
//! Renders the Top-Left (`=`) Workspace & Cross-Machine Project Switcher (`sidebar-view.js` +
//! `sidebar-events.js` + `workspace-modal.js` + `win-tree.js` unified):
//! - Connection & account whisper header pill (`MC01`) + Global Emergency Brake (`全局暂停/恢复`);
//! - CEO Origin Home entry + 4 Global Views (`Memory 记忆中心`, `Stats 算力与低功耗`, `Inbox 跨机通讯`, `Patrol 全局巡检`);
//! - Pinned & Cross-Machine Projects grouped via `MC02 PlanarGroupListChip` with green/red task pulse;
//! - Bottom dock: `+ Workspace` & `[🔍 | ⚙]` quick triggers.

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::{
    render_count_pill, render_icon_whisper_pill, render_planar_group_box, PlanarGroupRow,
};
use crate::ops::PrimaryScene;
use crate::store::UiV2AppStore;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

#[derive(Debug, Clone)]
pub struct SpaceIndexViewModel {
    pub account_pill_label: String,
    pub conn_icon: IconId,
    pub conn_dot: DotSemantic,
    pub global_paused: bool,
    pub is_ceo_home: bool,
    pub global_rows: Vec<PlanarGroupRow>,
    pub pinned_project_rows: Vec<PlanarGroupRow>,
    pub cross_host_rows: Vec<PlanarGroupRow>,
}

fn project_space_index_vm(store: &UiV2AppStore) -> Result<SpaceIndexViewModel, String> {
    let handle = if store.conn.account_handle.is_empty() {
        "未登录"
    } else {
        store.conn.account_handle.as_str()
    };
    let account_pill_label = format!("{} · {}", store.conn.profile.label(), handle);

    let global_rows = vec![
        PlanarGroupRow {
            leading_icon: Some((
                IconId::CeoHome,
                if store.scene == PrimaryScene::CeoOriginHome {
                    store.ceo_pulse_dot()
                } else {
                    DotSemantic::None
                },
            )),
            title: "CEO 全局总控主页 (global:ceo)".to_string(),
            subtitle: Some("默认起点 · 跨项目统筹与审批".to_string()),
            trailing_text: Some(
                if store.scene == PrimaryScene::CeoOriginHome {
                    "当前"
                } else {
                    "进入 ›"
                }
                .to_string(),
            ),
            trailing_dot: DotSemantic::None,
            action_attr: Some(("data-route".into(), "nav.home_ceo".into())),
            highlighted: store.scene == PrimaryScene::CeoOriginHome,
        },
        PlanarGroupRow::interactive(
            Some((
                IconId::PanelMemory,
                if store.memory_candidates.is_empty() {
                    DotSemantic::None
                } else {
                    DotSemantic::Normal
                },
            )),
            "全局记忆中心 (Reviewer 审批)",
            None,
            format!("{} 待审 ›", store.memory_candidates.len()),
            "data-goto-panel",
            "memory",
        ),
        PlanarGroupRow::interactive(
            Some((IconId::PanelStats, DotSemantic::Normal)),
            "跨机算力与低功耗监控",
            None,
            format!("{} 台在线 ›", store.hosts.iter().filter(|h| h.online).count()),
            "data-goto-panel",
            "stats",
        ),
        PlanarGroupRow::interactive(
            Some((IconId::PanelInbox, DotSemantic::None)),
            "跨 Agent 通讯与免审批路径",
            None,
            "查看 ›",
            "data-goto-panel",
            "inbox",
        ),
        PlanarGroupRow::interactive(
            Some((IconId::PanelPatrol, DotSemantic::Normal)),
            "全局 2h 巡检与自愈 Playbook",
            None,
            "正常 ›",
            "data-goto-panel",
            "patrol",
        ),
    ];

    let mut pinned_project_rows = Vec::new();
    let mut cross_host_rows = Vec::new();

    for proj in &store.projects {
        let dot = if proj.alert_count > 0 {
            DotSemantic::Abnormal
        } else if proj.running_count > 0 {
            DotSemantic::Normal
        } else {
            DotSemantic::None
        };
        let host_label = store
            .hosts
            .iter()
            .find(|h| h.host_id == proj.host_id)
            .map(|h| h.display_name.as_str())
            .unwrap_or(proj.host_id.as_str());
        let trailing = if proj.alert_count > 0 {
            format!("{} 待拍板", proj.alert_count)
        } else if proj.running_count > 0 {
            format!("{} 运行", proj.running_count)
        } else {
            "空闲".to_string()
        };
        let is_selected = store.scene == PrimaryScene::ProjectExplicitSession
            && store.active_project_id == proj.id;
        let row = PlanarGroupRow {
            leading_icon: Some((
                if proj.pinned {
                    IconId::ActPin
                } else {
                    IconId::ActFolder
                },
                dot,
            )),
            title: proj.name.clone(),
            subtitle: Some(format!("{} · {}", proj.workspace_group, host_label)),
            trailing_text: Some(trailing),
            trailing_dot: dot,
            action_attr: Some(("data-select-project".into(), proj.id.clone())),
            highlighted: is_selected,
        };
        if proj.pinned {
            pinned_project_rows.push(row);
        } else {
            cross_host_rows.push(row);
        }
    }

    Ok(SpaceIndexViewModel {
        account_pill_label,
        conn_icon: store.conn.profile.icon(),
        conn_dot: store.conn.status_dot(),
        global_paused: store.remote_flags.global_paused,
        is_ceo_home: store.scene == PrimaryScene::CeoOriginHome,
        global_rows,
        pinned_project_rows,
        cross_host_rows,
    })
}

fn emit_space_index_html(vm: SpaceIndexViewModel) -> Result<String, String> {
    let conn_pill = render_icon_whisper_pill(
        vm.conn_icon,
        vm.conn_dot,
        &vm.account_pill_label,
        Some(("data-route", "nav.settings.client")),
    );
    let brake_pill = if vm.global_paused {
        render_count_pill("已急停 · 点击恢复", DotSemantic::Abnormal)
    } else {
        render_count_pill("全局正常 · 急停", DotSemantic::Normal)
    };

    let mut out = String::with_capacity(3200);
    out.push_str(&format!(
        r#"<aside class="ha-space-index" aria-label="空间与跨机项目索引"><div class="space-idx-head" style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:12px;">{conn_pill}<button type="button" class="text-link-mini" data-ui-act="toggle-global-pause">{brake_pill}</button></div>"#
    ));

    out.push_str(r#"<div class="settings-sec-label"><span>主页与全局统筹</span><span>global:ceo</span></div>"#);
    out.push_str(&render_planar_group_box(&vm.global_rows));

    if !vm.pinned_project_rows.is_empty() {
        out.push_str(r#"<div class="settings-sec-label"><span>置顶项目（点击进入交互 Agent）</span><span>Pinned</span></div>"#);
        out.push_str(&render_planar_group_box(&vm.pinned_project_rows));
    }

    if !vm.cross_host_rows.is_empty() {
        out.push_str(r#"<div class="settings-sec-label"><span>跨机发现项目（ZTerm 节点）</span><span>Cluster</span></div>"#);
        out.push_str(&render_planar_group_box(&vm.cross_host_rows));
    }

    out.push_str(&format!(
        r#"<div class="space-idx-foot" style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-top:14px;"><button type="button" class="mini-pill-action" data-goto-panel="inbox" style="flex:1;">{}<span>+ Workspace 目录</span></button><button type="button" class="mini-pill-action" data-route="nav.settings.client" aria-label="系统配置">{}</button></div></aside>"#,
        render_icon_svg(IconId::ActFolder, 15, DotSemantic::None),
        render_icon_svg(
            IconId::SysGear,
            16,
            if vm.is_ceo_home {
                DotSemantic::None
            } else {
                DotSemantic::Normal
            }
        ),
    ));
    Ok(out)
}

fn step_space_index_vm(store: &UiV2AppStore, _req: ()) -> Result<SpaceIndexViewModel, String> {
    project_space_index_vm(store)
}

fn step_space_index_html(_store: &UiV2AppStore, vm: SpaceIndexViewModel) -> Result<String, String> {
    emit_space_index_html(vm)
}

/// Netlist-registered `UiV2SpaceIndexCircuit` (`StaticChain::bind_chips`).
#[appsdk_chip_compiler::compile_chips(typed)]
pub fn ui_v2_space_index_circuit() -> impl CompositeChip<UiV2AppStore, (), String> {
    StaticChain::bind_chips(
        "UiV2SpaceIndexCircuit",
        "space_index_req",
        "space_index_html",
        [
            Chip::new(
                "C2ProjectSpaceVm",
                "space_index_req",
                "space_index_vm",
                Effect::Pure,
                step_space_index_vm,
            ),
            Chip::new(
                "C2EmitSpaceHtml",
                "space_index_vm",
                "space_index_html",
                Effect::Pure,
                step_space_index_html,
            ),
        ],
    )
}

/// Renders `C2 SpaceIndexChip` via `UiV2SpaceIndexCircuit`.
pub fn render_space_index_chip(store: &UiV2AppStore) -> Result<String, String> {
    ui_v2_space_index_circuit().run(store, ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_ceo_origin_pinned_projects_cross_machine_projects_and_emergency_brake() {
        let store = UiV2AppStore::new(392);
        let html = render_space_index_chip(&store).unwrap();
        assert!(html.contains("CEO 全局总控主页"));
        assert!(html.contains("HumanAgent"));
        assert!(html.contains("ZTerm 跨机终端"));
        assert!(html.contains(r#"data-ui-act="toggle-global-pause""#));
        assert!(!html.contains("3b82f6"));
    }
}
