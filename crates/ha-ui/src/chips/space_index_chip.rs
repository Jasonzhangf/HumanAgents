//! Tier-2 Composite Surface Chip `C2 SpaceIndexChip` (`O12 UiCircuit2 + MC01 + MC02`).
//!
//! Renders the Top-Left (`=`) Workspace, Global Agent Session & Cross-Machine Project Switcher:
//! - Connection & account whisper header pill (`MC01`) + Global Emergency Brake (`全局暂停/恢复`);
//! - CEO Origin Home entry + clickable Global Agent Sessions (`global:implicit`, `global:auditor`, etc.)
//!   + 4 Global Views (`Memory`, `Stats`, `Inbox`, `Patrol`);
//! - Local & Cross-Machine Projects grouped via `MC02 PlanarGroupListChip`, with 1-click jump to
//!   any project or any agent role (`explicit` / `implicit` / `auditor`) inside the active project;
//! - Bottom dock: `+ Workspace 目录`, `切回 V1`, and `⚙` quick triggers.

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::{
    render_count_pill, render_icon_whisper_pill, render_planar_group_box, PlanarGroupRow,
};
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, PrimaryScene, UiL0DomProjection,
    UiL0ViewGuard, UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use crate::store::{AgentSessionEntry, UiV2AppStore};

#[derive(Debug, Clone)]
pub struct SpaceIndexViewModel {
    pub account_pill_label: String,
    pub conn_icon: IconId,
    pub conn_dot: DotSemantic,
    pub global_paused: bool,
    pub is_ceo_home: bool,
    pub ceo_agent_key: String,
    pub active_agent_key: String,
    pub global_rows: Vec<PlanarGroupRow>,
    pub global_agent_pills: Vec<AgentSessionEntry>,
    pub pinned_project_rows: Vec<PlanarGroupRow>,
    pub cross_host_rows: Vec<PlanarGroupRow>,
    pub active_project_agents: Vec<AgentSessionEntry>,
    pub live_hydrating: bool,
}

fn project_space_index_vm(store: &UiV2AppStore) -> Result<SpaceIndexViewModel, String> {
    let handle = if store.conn.account_handle.is_empty() {
        "本机"
    } else {
        store.conn.account_handle.as_str()
    };
    let account_pill_label = format!("{} · {}", store.conn.profile.label(), handle);
    let is_ceo_active = store.scene == PrimaryScene::CeoOriginHome
        && store.active_agent_key == store.ceo_agent_key;

    let global_rows = vec![
        PlanarGroupRow {
            leading_icon: Some((
                IconId::CeoHome,
                if is_ceo_active {
                    store.ceo_pulse_dot()
                } else {
                    DotSemantic::None
                },
            )),
            title: format!("CEO 全局总控主页 ({})", store.ceo_agent_key),
            subtitle: Some("默认起点 · 跨项目统筹与审批".to_string()),
            trailing_text: Some(if is_ceo_active { "当前" } else { "进入 ›" }.to_string()),
            trailing_dot: DotSemantic::None,
            action_attr: Some(("data-select-session".into(), store.ceo_agent_key.clone())),
            highlighted: is_ceo_active,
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
            format!(
                "{} 台在线 ›",
                store.hosts.iter().filter(|h| h.online).count().max(1)
            ),
            "data-goto-panel",
            "stats",
        ),
        PlanarGroupRow::interactive(
            Some((IconId::PanelInbox, DotSemantic::None)),
            "跨 Agent 通讯与工作区目录",
            None,
            "管理 ›",
            "data-goto-panel",
            "inbox",
        ),
        PlanarGroupRow::interactive(
            Some((IconId::PanelPatrol, DotSemantic::Normal)),
            "全局 2h 巡检与自愈 Playbook",
            None,
            "查看 ›",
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
            "进入 ›".to_string()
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

    let active_project_agents = if store.scene == PrimaryScene::ProjectExplicitSession {
        store
            .active_project()
            .map(|p| p.agents.clone())
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    Ok(SpaceIndexViewModel {
        account_pill_label,
        conn_icon: store.conn.profile.icon(),
        conn_dot: store.conn.status_dot(),
        global_paused: store.remote_flags.global_paused,
        is_ceo_home: store.scene == PrimaryScene::CeoOriginHome,
        ceo_agent_key: store.ceo_agent_key.clone(),
        active_agent_key: store.active_agent_key.clone(),
        global_rows,
        global_agent_pills: store.global_agents.clone(),
        pinned_project_rows,
        cross_host_rows,
        active_project_agents,
        live_hydrating: store.live_hydrating,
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
        render_count_pill("已急停 · 恢复", DotSemantic::Abnormal)
    } else {
        render_count_pill("正常 · 急停", DotSemantic::Normal)
    };

    let mut out = String::with_capacity(4200);
    out.push_str(&format!(
        r#"<aside class="ha-space-index" aria-label="空间与跨机项目索引"><div class="space-idx-head" style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:12px;">{conn_pill}<button type="button" class="text-link-mini" data-ui-act="toggle-global-pause">{brake_pill}</button></div>"#
    ));

    out.push_str(&format!(
        r#"<div class="settings-sec-label"><span>主页与全局统筹</span><span>{}</span></div>"#,
        escape_html(&vm.ceo_agent_key)
    ));
    out.push_str(&render_planar_group_box(&vm.global_rows));

    if vm.global_agent_pills.len() > 1 {
        out.push_str(
            r#"<div style="display:flex;flex-wrap:wrap;gap:6px;margin:6px 0 12px;">"#,
        );
        for ag in &vm.global_agent_pills {
            let is_cur = ag.key == vm.active_agent_key;
            let style = if is_cur {
                "background:#ffffff;color:#000000;font-weight:650;"
            } else {
                ""
            };
            out.push_str(&format!(
                r#"<button type="button" class="chip-btn" data-select-session="{}" style="{style}">{}</button>"#,
                escape_html(&ag.key),
                escape_html(&ag.name)
            ));
        }
        out.push_str("</div>");
    }

    if !vm.pinned_project_rows.is_empty() {
        out.push_str(
            r#"<div class="settings-sec-label"><span>工作区项目（点击进入交互会话）</span><span>Projects</span></div>"#,
        );
        out.push_str(&render_planar_group_box(&vm.pinned_project_rows));
    }

    if !vm.cross_host_rows.is_empty() {
        out.push_str(
            r#"<div class="settings-sec-label"><span>跨机发现项目（节点）</span><span>Cluster</span></div>"#,
        );
        out.push_str(&render_planar_group_box(&vm.cross_host_rows));
    }

    if vm.pinned_project_rows.is_empty() && vm.cross_host_rows.is_empty() {
        let msg = if vm.live_hydrating {
            "正在同步守护进程真实工作区与项目..."
        } else {
            "当前暂无已注册项目 · 点击下方「+ Workspace」添加"
        };
        out.push_str(&format!(
            r#"<div class="group-box" style="padding:12px 14px;font-size:12.5px;color:var(--text-2);">{msg}</div>"#
        ));
    }

    if vm.active_project_agents.len() > 1 {
        out.push_str(
            r#"<div class="settings-sec-label"><span>当前项目角色会话直达</span><span>Sessions</span></div><div style="display:flex;flex-wrap:wrap;gap:6px;margin-bottom:10px;">"#,
        );
        for ag in &vm.active_project_agents {
            let is_cur = ag.key == vm.active_agent_key;
            let style = if is_cur {
                "background:#ffffff;color:#000000;font-weight:650;"
            } else {
                ""
            };
            out.push_str(&format!(
                r#"<button type="button" class="chip-btn" data-select-session="{}" style="{style}">{}</button>"#,
                escape_html(&ag.key),
                escape_html(&ag.name)
            ));
        }
        out.push_str("</div>");
    }

    out.push_str(&format!(
        r#"<div class="space-idx-foot" style="display:flex;align-items:center;justify-content:space-between;gap:6px;margin-top:14px;"><button type="button" class="mini-pill-action" data-goto-panel="inbox" style="flex:1;">{}<span>+ Workspace</span></button><a href="/" class="mini-pill-action" style="text-decoration:none;" title="切回 V1 生产界面">V1 ↗</a><button type="button" class="mini-pill-action" data-route="nav.settings.client" aria-label="系统配置">{}</button></div></aside>"#,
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

#[derive(Clone, Copy)]
pub struct SpaceIndexCircuitReq<'a>(pub &'a UiV2AppStore);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for SpaceIndexCircuitReq<'a> {
    type Output = SpaceIndexViewModel;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        project_space_index_vm(req.0)
    }
}

impl UiL0DomProjection<UiV2ChipPolicyTable> for SpaceIndexViewModel {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, vm: Self) -> Result<String, String> {
        emit_space_index_html(vm)
    }
}

#[compile_chips(typed)]
pub fn ui_v2_space_index_circuit<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, SpaceIndexCircuitReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2SpaceIndexCircuit",
        "ui_v2_store_ref",
        "space_index_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "ui_v2_store_ref",
                "space_index_vm",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "space_index_vm",
                "space_index_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
    )
}

pub fn render_space_index_chip(store: &UiV2AppStore) -> Result<String, String> {
    ui_v2_space_index_circuit().run(&UI_V2_CHIP_POLICY_TABLE, SpaceIndexCircuitReq(store))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_ceo_origin_clickable_sessions_projects_and_emergency_brake() {
        let store = UiV2AppStore::new(392);
        let html = render_space_index_chip(&store).unwrap();
        assert!(html.contains("CEO 全局总控主页"));
        assert!(html.contains("HumanAgent"));
        assert!(html.contains("ZTerm 跨机终端"));
        assert!(html.contains(r#"data-select-session="global:ceo""#));
        assert!(html.contains(r#"data-select-project="humanagent""#));
        assert!(html.contains(r#"data-ui-act="toggle-global-pause""#));
        assert!(!html.contains("3b82f6"));
    }
}
