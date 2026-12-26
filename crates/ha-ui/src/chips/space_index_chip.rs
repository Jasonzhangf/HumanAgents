//! Tier-2 Composite Surface Chip `C2 SpaceIndexChip` (`O12 UiCircuit2 + MC01 + MC07`).
//!
//! Left rail shows Sessions only: project groups contain flat session rows with a single
//! semantic status and the count of workers currently executing under that session.
//! Worker / sub-task nesting is intentionally kept out of the left rail; it lives inside
//! the active Session as a second-layer Workers view.

// @chip:circuit-pure

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::render_empty_group_notice;
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, PrimaryScene, UiL0DomProjection,
    UiL0ViewGuard, UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use crate::store::{ChatSessionSummary, UiV2AppStore};
use appsdk_chip_compiler::compile_chips;
use ha_types::TaskSnapshot;
use pipeline_runtime::operators::mux;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

#[derive(Debug, Clone)]
pub struct SessionRowVm {
    pub session_id: String,
    pub agent_key: String,
    pub title: String,
    pub preview: String,
    pub is_active: bool,
    pub dot_cls: &'static str,
    pub worker_count: usize,
    pub pending_count: usize,
    pub is_history: bool,
}

#[derive(Debug, Clone)]
pub struct ProjectSessionsVm {
    pub id: String,
    pub name: String,
    pub is_global: bool,
    pub cwd: String,
    pub is_selected: bool,
    pub is_expanded: bool,
    pub menu_open: bool,
    pub worker_count: usize,
    pub pending_count: usize,
    pub sessions: Vec<SessionRowVm>,
}

#[derive(Debug, Clone)]
pub struct SpaceIndexViewModel {
    pub account_pill_label: String,
    pub online_hosts_count: usize,
    pub global_paused: bool,
    pub live_hydrating: bool,
    pub projects: Vec<ProjectSessionsVm>,
}

fn project_explicit_agent_key(project_id: &str) -> String {
    format!("{project_id}:explicit")
}

fn is_worker_task(task: &TaskSnapshot, endpoint_agent_key: &str, store: &UiV2AppStore) -> bool {
    task.parent_task_id.is_some()
        || task.subagent_role.is_some()
        || task
            .agent_key
            .as_deref()
            .is_some_and(|k| k != endpoint_agent_key && !store.is_ceo_agent_key(k))
}

fn count_project_workers(
    store: &UiV2AppStore,
    project_id: &str,
    endpoint_agent_key: &str,
) -> usize {
    store
        .sse_store
        .tasks()
        .values()
        .filter(|t| {
            store.task_belongs_to_project(t, project_id)
                && store.is_task_actually_working(t)
                && is_worker_task(t, endpoint_agent_key, store)
        })
        .count()
}

fn session_rows_for_agent(
    store: &UiV2AppStore,
    agent_key: &str,
    project_id: &str,
    worker_count: usize,
    pending_count: usize,
) -> Vec<SessionRowVm> {
    let mut sessions: Vec<ChatSessionSummary> = store
        .sessions_by_agent
        .get(agent_key)
        .cloned()
        .filter(|sessions| !sessions.is_empty())
        .unwrap_or_else(|| store.sessions_for_agent(agent_key));
    sessions.sort_by(|a, b| {
        let a_live = !a.archived && (a.has_live_task || a.is_main);
        let b_live = !b.archived && (b.has_live_task || b.is_main);
        b_live
            .cmp(&a_live)
            .then_with(|| b.is_main.cmp(&a.is_main))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });
    let main_id = sessions
        .iter()
        .find(|s| s.is_main)
        .map(|s| s.session_id.clone())
        .unwrap_or_else(|| ha_types::DEFAULT_MAIN_SESSION_ID.to_string());
    let is_global_scope = project_id == "global";
    sessions
        .into_iter()
        .map(|s| {
            let is_main = s.is_main || s.session_id == main_id;
            let workers = mux::mux2(
                is_main,
                worker_count,
                mux::mux2(s.has_live_task, 1, 0),
            );
            let pending = mux::mux2(is_main && !is_global_scope, pending_count, 0);
            let dot_cls = mux::mux2(
                pending > 0,
                "alert",
                mux::mux2(workers > 0 || s.has_live_task, "live", "idle"),
            );
            let preview_raw = s.last_message_preview.trim();
            let preview_short: String = preview_raw.chars().take(26).collect();
            let preview = mux::mux2_owned(
                preview_raw.chars().count() > 26,
                format!("{preview_short}…"),
                preview_short,
            );
            let is_active = store.active_agent_key == agent_key
                && store.active_session_id == s.session_id
                && store.active_center_tab != "board";
            SessionRowVm {
                session_id: s.session_id,
                agent_key: agent_key.to_string(),
                title: mux::mux2_owned(
                    s.title.trim().is_empty(),
                    "主会话".to_string(),
                    s.title.clone(),
                ),
                preview,
                is_active,
                dot_cls,
                worker_count: workers,
                pending_count: pending,
                is_history: s.archived || (!s.is_main && !s.has_live_task && !is_active),
            }
        })
        .collect()
}

fn project_space_index_vm(store: &UiV2AppStore) -> Result<SpaceIndexViewModel, String> {
    let online_hosts_count = store.hosts.iter().filter(|h| h.online).count().max(1);
    let mut projects: Vec<ProjectSessionsVm> = Vec::with_capacity(store.projects.len() + 1);

    let ceo_key = mux::mux2_owned(
        store.ceo_agent_key.trim().is_empty(),
        "global:ceo".to_string(),
        store.ceo_agent_key.clone(),
    );
    let ceo_pending = store.ceo_pending_approval_count();
    let ceo_sessions = session_rows_for_agent(store, &ceo_key, "global", 0, 0);
    projects.push(ProjectSessionsVm {
        id: "global".to_string(),
        name: "CEO".to_string(),
        is_global: true,
        cwd: String::new(),
        is_selected: store.scene == PrimaryScene::CeoOriginHome,
        is_expanded: store.folds.is_open_or("space_proj:global", true),
        menu_open: false,
        worker_count: 0,
        pending_count: ceo_pending,
        sessions: ceo_sessions,
    });

    for proj in &store.projects {
        let agent_key = project_explicit_agent_key(&proj.id);
        let worker_count = count_project_workers(store, &proj.id, &agent_key);
        let pending_count = store.approvals_for_project(&proj.id).len();
        let sessions = session_rows_for_agent(
            store,
            &agent_key,
            &proj.id,
            worker_count,
            pending_count,
        );
        let name = store.project_display_name(Some(&proj.id), None);
        let fold_key = format!("space_proj:{}", proj.id);
        projects.push(ProjectSessionsVm {
            id: proj.id.clone(),
            name,
            is_global: false,
            cwd: proj.cwd.clone(),
            is_selected: store.scene == PrimaryScene::ProjectExplicitSession
                && store.active_project_id == proj.id,
            is_expanded: store
                .folds
                .is_open_or(&fold_key, store.is_space_project_default_open(&proj.id)),
            menu_open: store.folds.is_open(&format!("proj_menu:{}", proj.id)),
            worker_count,
            pending_count,
            sessions,
        });
    }

    Ok(SpaceIndexViewModel {
        account_pill_label: "本机回环直连".to_string(),
        online_hosts_count,
        global_paused: store.remote_flags.global_paused,
        live_hydrating: store.live_hydrating,
        projects,
    })
}

fn project_state_html(proj: &ProjectSessionsVm) -> String {
    mux::mux2_lazy(
        proj.worker_count > 0,
        (),
        |_| {
            format!(
                r#"<span class="proj-busy-badge node-state ws-state-badge"><span class="dot live" aria-hidden="true"></span>{} workers</span>"#,
                proj.worker_count
            )
        },
        |_| {
            mux::mux2_lazy(
                proj.pending_count > 0,
                (),
                |_| {
                    String::from(
                        r#"<span class="proj-busy-badge node-state ws-state-badge"><span class="dot alert" aria-hidden="true"></span>待处理</span>"#,
                    )
                },
                |_| {
                    String::from(
                        r#"<span class="proj-busy-badge node-state ws-state-badge"><span class="dot idle" aria-hidden="true"></span>空闲</span>"#,
                    )
                },
            )
        },
    )
}

fn project_pending_badge_html(proj: &ProjectSessionsVm) -> String {
    mux::mux2_lazy(
        proj.pending_count > 0,
        proj.pending_count,
        |n| {
            let esc_id = escape_html(&proj.id);
            let ic = render_icon_svg(IconId::PanelInbox, 12, DotSemantic::None);
            format!(
                r#"<button type="button" class="ws-pending-badge" data-open-drawer="approvals" data-approval-project="{esc_id}" title="待审批 {n}" aria-label="待审批 {n}">{ic}<span>{n}</span></button>"#
            )
        },
        |_| String::new(),
    )
}

fn emit_project_menu_html(proj: &ProjectSessionsVm) -> String {
    mux::mux2_lazy(
        proj.is_global || !proj.menu_open,
        (),
        |_| String::new(),
        |_| {
            let esc_id = escape_html(&proj.id);
            let esc_name = escape_html(&proj.name);
            let esc_cwd = escape_html(&proj.cwd);
            let confirm = escape_html(&format!(
                "确定删除项目「{}」？关联运行中的任务会被停止，此操作不可撤销。",
                proj.name
            ));
            format!(
                r#"<div class="proj-action-menu" data-project-menu="{esc_id}"><label><span>项目名称</span><input type="text" data-proj-field="name" value="{esc_name}" placeholder="项目名称"></label><label><span>工作目录</span><input type="text" data-proj-field="cwd" value="{esc_cwd}" placeholder="/path/to/project"></label><div class="proj-action-buttons"><button type="button" class="subtle-btn" data-bop-form="sidebar-proj-update:{esc_id}">保存</button><button type="button" class="proj-delete-btn" data-bop="project:{esc_id}:delete" data-bop-arg1="force" data-bop-confirm="{confirm}">删除</button></div></div>"#
            )
        },
    )
}

fn render_session_worker_badge(row: &SessionRowVm) -> String {
    mux::mux2_lazy(
        row.pending_count > 0,
        (),
        |_| {
            format!(
                r#"<span class="worker-badge is-wait"><span class="dot alert" aria-hidden="true"></span>{} 待审批</span>"#,
                row.pending_count
            )
        },
        |_| {
            mux::mux2_lazy(
                row.worker_count > 0,
                (),
                |_| {
                    let text = mux::mux2_owned(
                        row.worker_count == 1,
                        "1 worker".to_string(),
                        format!("{} workers", row.worker_count),
                    );
                    format!(
                        r#"<span class="worker-badge is-live"><span class="dot live" aria-hidden="true"></span>{text}</span>"#
                    )
                },
                |_| String::from(r#"<span class="worker-badge is-zero">0 workers</span>"#),
            )
        },
    )
}

fn session_row_html(row: &SessionRowVm) -> String {
    let esc_sid = escape_html(&row.session_id);
    let esc_agent = escape_html(&row.agent_key);
    let esc_title = escape_html(&row.title);
    let selected_cls = mux::mux2(row.is_active, " is-selected", "");
    let aria_current = mux::mux2(row.is_active, "true", "false");
    let preview_html = mux::mux2_lazy(
        row.preview.is_empty(),
        (),
        |_| String::from("交互 Agent"),
        |_| format!("交互 Agent · {}", escape_html(&row.preview)),
    );
    let worker_badge = render_session_worker_badge(row);
    format!(
        r#"<button type="button" class="session-row{selected_cls}" data-select-chat-session="{esc_sid}" data-chat-agent-key="{esc_agent}" data-nav="session" aria-current="{aria_current}"><span class="session-main"><span class="dot {dot}" aria-hidden="true"></span><span class="session-title">{esc_title}</span></span><span class="session-foot"><span class="session-sub">{preview_html}</span>{worker_badge}</span></button>"#,
        dot = row.dot_cls,
    )
}

fn emit_project_node_html(proj: &ProjectSessionsVm) -> String {
    let selected_cls = mux::mux2(proj.is_selected, " selected-proj", "");
    let busy_cls = mux::mux2(
        proj.worker_count > 0 || proj.pending_count > 0,
        " is-busy",
        "",
    );
    let expanded_cls = mux::mux2(proj.is_expanded, " expanded", " collapsed");
    let caret = mux::mux2(proj.is_expanded, "▾", "▸");
    let fold_key = format!("space_proj:{}", proj.id);
    let esc_id = escape_html(&proj.id);
    let esc_name = escape_html(&proj.name);
    let proj_state = project_state_html(proj);
    let pending_badge = project_pending_badge_html(proj);
    let new_session_btn = {
        let agent_key = mux::mux2_owned(
            proj.is_global,
            format!("{}:ceo", mux::mux2(proj.id == "global", "global", proj.id.as_str())),
            project_explicit_agent_key(&proj.id),
        );
        let kind = mux::mux2(proj.is_global, "sub", "new");
        format!(
            r#"<button type="button" class="proj-new-session-btn" data-create-chat-session="{agent}" data-create-session-kind="{kind}" title="New Session" aria-label="New Session">+ New</button>"#,
            agent = escape_html(&agent_key),
        )
    };
    let proj_menu_btn = mux::mux2_lazy(
        proj.is_global,
        (),
        |_| String::new(),
        |_| {
            let more_ic = render_icon_svg(IconId::ActMore, 15, DotSemantic::None);
            format!(
                r#"<button type="button" class="proj-menu-btn icon-only-btn" data-toggle-fold="{}" data-sidebar-project-menu="{esc_id}" aria-expanded="{}" aria-label="项目操作" title="编辑 / 删除项目">{more_ic}</button>"#,
                escape_html(&format!("proj_menu:{}", proj.id)),
                proj.menu_open,
            )
        },
    );
    let proj_folder_icon = render_icon_svg(
        mux::mux2(proj.is_global, IconId::AgentCeo, IconId::ActFolder),
        15,
        DotSemantic::None,
    );
    let mut sessions_html = String::new();
    mux::mux2_lazy(
        proj.is_expanded,
        (),
        |_| {
            let online: Vec<&SessionRowVm> = proj.sessions.iter().filter(|r| !r.is_history).collect();
            let history: Vec<&SessionRowVm> = proj.sessions.iter().filter(|r| r.is_history).collect();
            sessions_html.push_str(r#"<div class="session-list">"#);
            for row in &online {
                sessions_html.push_str(&session_row_html(row));
            }
            mux::mux2_lazy(
                proj.sessions.is_empty(),
                (),
                |_| {
                    sessions_html.push_str(&format!(
                        r#"<div class="session-empty">{}</div>"#,
                        render_empty_group_notice("暂无会话")
                    ))
                },
                |_| (),
            );
            sessions_html.push_str("</div>");
            mux::mux2_lazy(
                history.is_empty(),
                (),
                |_| (),
                |_| {
                    sessions_html.push_str(r#"<div class="session-history-group"><div class="session-history-head">历史会话</div><div class="session-list is-history">"#);
                    for row in &history {
                        sessions_html.push_str(&session_row_html(row));
                    }
                    sessions_html.push_str("</div></div>");
                },
            );
        },
        |_| (),
    );
    format!(
        r#"<div class="proj-node rail-proj-wrap{selected_cls}{busy_cls}{expanded_cls}"><div class="proj-row rail-proj-head"><span class="proj-row-title rail-proj-left"><button type="button" class="caret-btn" data-toggle-fold="{}" aria-expanded="{}" aria-label="展开或收起 {esc_name}">{caret}</button><button type="button" class="proj-row-left rail-proj-left" data-select-project="{esc_id}"><span class="proj-folder-icon" aria-hidden="true">{proj_folder_icon}</span><span class="proj-row-name rail-proj-title">{esc_name}</span></button></span><span class="proj-row-right">{proj_state}{pending_badge}{new_session_btn}{proj_menu_btn}</span></div>{menu}{sessions_html}</div>"#,
        escape_html(&fold_key),
        proj.is_expanded,
        menu = emit_project_menu_html(proj),
    )
}

fn emit_space_index_html(vm: SpaceIndexViewModel) -> Result<String, String> {
    let brake_title = mux::mux2(vm.global_paused, "恢复全部运行", "暂停全部运行");
    let brake_ic = render_icon_svg(
        mux::mux2(vm.global_paused, IconId::ActPlay, IconId::ActPause),
        14,
        DotSemantic::None,
    );
    let brake_cls = mux::mux2(
        vm.global_paused,
        "brake-all-btn compact icon-only-btn",
        "brake-all-btn compact hot icon-only-btn",
    );
    let acct_ic = render_icon_svg(IconId::SysAccount, 15, DotSemantic::None);
    let plus_ic = render_icon_svg(IconId::ActPlus, 13, DotSemantic::None);
    let total_sessions: usize = vm.projects.iter().map(|p| p.sessions.len()).sum();
    let mut out = String::with_capacity(4800);
    out.push_str(r#"<aside class="ha-space-index space-rail ha-sessions-sidebar" aria-label="Sessions"><div class="sb-top"><div class="brand"><span class="brand-mark">H</span><span>HumanAgent</span></div>"#);
    out.push_str(&format!(
        r#"<button type="button" class="{brake_cls}" data-ui-act="toggle-global-pause" title="{brake_title}" aria-label="{brake_title}">{brake_ic}</button></div>"#
    ));
    out.push_str(&format!(
        r#"<div class="account-entry-card logged-in"><div class="account-entry-info"><span class="acct-dot ok"></span><div class="account-entry-text"><div class="account-entry-title">{}</div><div class="muted" style="font-size:10px;">跨机在线 {}</div></div></div><button type="button" class="subtle-btn icon-only-btn" data-route="nav.settings.client" title="账号与连接" aria-label="账号">{acct_ic}</button></div>"#,
        escape_html(&vm.account_pill_label),
        vm.online_hosts_count,
    ));
    out.push_str(&format!(
        r#"<div class="sb-section-label"><span class="sb-section-title"><span>Sessions</span><span class="sb-session-count">{total_sessions}</span></span><button type="button" class="sb-new-ws-btn" data-goto-panel="workspaces" title="添加新工作区 (New Workspace)" aria-label="New Workspace">{plus_ic}<span>New Workspace</span></button></div><div class="proj-list" id="workspace-tree">"#
    ));
    let mut projects_html = String::new();
    for proj in &vm.projects {
        projects_html.push_str(&emit_project_node_html(proj));
    }
    let empty_text = mux::mux2(
        vm.live_hydrating,
        "正在同步会话…",
        "暂无工作区或会话 · 点击上方「+ New Workspace」添加",
    );
    out.push_str(&mux::mux2_lazy(
        vm.projects.is_empty(),
        (),
        |_| render_empty_group_notice(empty_text),
        |_| projects_html,
    ));
    out.push_str(r#"</div></aside>"#);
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
    fn renders_sessions_only_with_worker_counts() {
        let mut store = UiV2AppStore::new(392);
        store
            .apply_action(crate::store::UiV2Action::SelectProject {
                project_id: "humanagent".into(),
            })
            .unwrap();
        let html = render_space_index_chip(&store).unwrap();
        assert!(html.contains("Sessions"), "sidebar must be Sessions-first");
        assert!(
            !html.contains("role-task-tree"),
            "sidebar must not nest task trees"
        );
        assert!(!html.contains("ws-peeks"), "sidebar must not render worker peeks");
        assert!(html.contains(r#"data-select-project="humanagent""#));
        assert!(html.contains(r#"data-toggle-fold="space_proj:humanagent""#));
        assert!(html.contains("worker"), "session rows must expose worker counts");
        assert!(html.contains("交互 Agent"), "session rows must identify the interactive session");
        assert!(html.contains(r#"data-select-chat-session="#));
        assert!(html.contains(r#"data-ui-act="toggle-global-pause""#));
        assert!(html.contains(r#"class="proj-new-session-btn""#), "project row must expose new-session button");
        assert!(html.contains(r#"data-create-chat-session="humanagent:explicit""#));
        assert!(html.contains("历史会话") || html.contains("session-list"), "history section contract");
    }

    #[test]
    fn pending_row_badge_opens_approval_inbox_and_is_never_dead() {
        let mut store = UiV2AppStore::new(392);
        store
            .apply_action(crate::store::UiV2Action::SelectProject {
                project_id: "humanagent".into(),
            })
            .unwrap();
        let html = render_space_index_chip(&store).unwrap();
        assert!(html.contains(r#"class="ws-pending-badge" data-open-drawer="approvals""#));
        assert!(!html.contains(r#"<span class="ws-pending-badge""#));
    }

    #[test]
    fn project_menu_and_fold_contract_remain_available() {
        let mut store = UiV2AppStore::new(392);
        let html = render_space_index_chip(&store).unwrap();
        assert!(html.contains(r#"data-sidebar-project-menu="humanagent""#));
        store
            .apply_action(crate::store::UiV2Action::ToggleFold {
                fold_key: "proj_menu:humanagent".into(),
            })
            .unwrap();
        let open_html = render_space_index_chip(&store).unwrap();
        assert!(open_html.contains(r#"data-bop-form="sidebar-proj-update:humanagent""#));
    }
}