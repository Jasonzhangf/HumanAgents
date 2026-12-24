//! Tier-2 Composite Surface Chip `C2 SpaceIndexChip` (`O12 UiCircuit2 + MC01 + MC07`).
//!
//! Renders the monochrome collapsible Workspace, Project & Runtime-Line Tree Switcher:
//! - Header: connection whisper pill (`MC01`) + Global Emergency Brake (`data-ui-act="toggle-global-pause"`);
//! - `全局总控` root node (`CEO 全局总控`, clickable `data-select-session="{ceo_agent_key}"`)
//!   with indented `全局任务历史` (`data-goto-panel="history"`) child branch;
//! - `项目空间` sorted by Attention -> Live -> Idle, each project collapsible via
//!   `data-toggle-fold="space_proj:{id}"` with readable user-facing roles, active background roles,
//!   nested monochrome active task trees (`render_live_task_tree_html_with_runtime`), and `任务历史` link;
//! - Compact 4-item global footer (`记忆`, `算力`, `巡检`, `工作区`) plus quick utility actions.

// @chip:circuit-pure

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::{
    render_count_pill, render_empty_group_notice, render_icon_whisper_pill,
    render_live_task_tree_html_with_runtime,
};
use crate::ops::{
    build_task_tree_nodes, escape_html, is_role_always_visible, is_task_currently_active,
    resolve_role_display_label, resolve_role_display_row, resolve_space_project_header_state,
    resolve_space_role_header_state, ui_l0_dom_projection, ui_l0_view_guard,
    ui_task_needs_human_attention, PrimaryScene, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use crate::store::{AgentSessionEntry, UiV2AppStore};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::operators::mux;
use ha_types::TaskSnapshot;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

#[derive(Debug, Clone)]
pub struct SpaceChatSessionItemVm {
    pub agent_key: String,
    pub session_id: String,
    pub title: String,
    pub is_active: bool,
    pub has_live_task: bool,
    pub can_archive: bool,
}

#[derive(Debug, Clone)]
pub struct SpaceRoleTreeNodeVm {
    pub key: String,
    pub label: String,
    pub is_active: bool,
    pub edge_cls: &'static str,
    pub state_cls: &'static str,
    pub status_text: String,
    pub nested_task_tree_html: String,
    pub chat_sessions: Vec<SpaceChatSessionItemVm>,
    pub create_session_kind: Option<&'static str>,
}

#[derive(Debug, Clone)]
pub struct SpaceProjectTreeNodeVm {
    pub id: String,
    pub name: String,
    pub dot_cls: &'static str,
    pub state_cls: &'static str,
    pub state_text: String,
    pub is_selected: bool,
    pub is_expanded: bool,
    pub priority_rank: u8,
    pub roles: Vec<SpaceRoleTreeNodeVm>,
    pub orphan_task_tree_html: String,
    pub is_global: bool,
}

#[derive(Debug, Clone)]
pub struct SpaceIndexViewModel {
    pub account_pill_label: String,
    pub conn_icon: IconId,
    pub conn_dot: DotSemantic,
    pub global_paused: bool,
    pub projects: Vec<SpaceProjectTreeNodeVm>,
    pub live_hydrating: bool,
    pub total_approvals_count: usize,
    pub memory_pending_count: usize,
    pub online_hosts_count: usize,
}

fn friendly_role_label(ag: &AgentSessionEntry) -> String {
    mux::mux_opt_lazy(
        resolve_role_display_row(&ag.role),
        |row| row.display_label.to_string(),
        || {
            let name = ag.name.trim();
            mux::mux2_owned(
                !name.is_empty(),
                name.to_string(),
                resolve_role_display_label(&ag.role).to_string(),
            )
        },
    )
}

fn role_sort_rank(role: &str) -> u8 {
    resolve_role_display_row(role)
        .map(|r| r.sort_rank)
        .unwrap_or(99)
}

fn role_has_alert(tasks: &[&TaskSnapshot]) -> bool {
    tasks
        .iter()
        .any(|task| ui_task_needs_human_attention(task))
}

fn project_space_index_vm(store: &UiV2AppStore) -> Result<SpaceIndexViewModel, String> {
    let handle = mux::mux2(
        store.conn.account_handle.is_empty(),
        "本机",
        store.conn.account_handle.as_str(),
    );
    let account_pill_label = format!("{} · {}", store.conn.profile.label(), handle);
    let is_ceo_active = store.scene == PrimaryScene::CeoOriginHome
        && store.active_agent_key == store.ceo_agent_key;
    let ceo_dot = store.ceo_pulse_dot();
    let pending_cnt = store.ceo_pending_approval_count();

    let all_active_tasks: Vec<&TaskSnapshot> = store
        .sse_store
        .tasks()
        .values()
        .filter(|t| is_task_currently_active(t))
        .collect();

    let ceo_sessions: Vec<SpaceChatSessionItemVm> = store
        .sessions_for_agent(&store.ceo_agent_key)
        .into_iter()
        .take(12)
        .map(|s| SpaceChatSessionItemVm {
            is_active: is_ceo_active && s.session_id == store.active_session_id,
            can_archive: !s.is_main,
            agent_key: store.ceo_agent_key.clone(),
            session_id: s.session_id,
            title: mux::mux2_owned(s.is_main, "主会话".to_string(), s.title),
            has_live_task: s.has_live_task,
        })
        .collect();

    let mut projects: Vec<SpaceProjectTreeNodeVm> = Vec::with_capacity(store.projects.len() + 1);

    // `global` is a regular top-level project node (parallel to every workspace project), not a
    // special global shortcut. It may be folded, selected, and expanded like any other project.
    let global_active_tasks: Vec<&TaskSnapshot> = all_active_tasks
        .iter()
        .copied()
        .filter(|t| store.task_belongs_to_project(t, "global"))
        .collect();
    let global_working_count = global_active_tasks
        .iter()
        .filter(|t| store.is_task_actually_working(t))
        .count();
    let global_is_expanded = store
        .folds
        .is_open_or("space_proj:global", true);
    let global_has_alert = ceo_dot == DotSemantic::Abnormal
        || pending_cnt > 0
        || role_has_alert(&global_active_tasks);
    let (global_priority, global_dot_cls, global_state_cls, global_state_text) =
        resolve_space_project_header_state(global_has_alert, global_working_count, global_is_expanded);

    let mut global_agents: Vec<AgentSessionEntry> = store.global_agents.clone();
    if !global_agents.iter().any(|a| a.key == store.ceo_agent_key) {
        global_agents.insert(
            0,
            AgentSessionEntry {
                key: store.ceo_agent_key.clone(),
                role: "ceo".to_string(),
                name: String::new(),
                project_id: "global".to_string(),
            },
        );
    }
    let mut global_roles: Vec<SpaceRoleTreeNodeVm> = Vec::new();
    for ag in &global_agents {
        let is_ceo = ag.key == store.ceo_agent_key;
        let owned: Vec<&TaskSnapshot> = global_active_tasks
            .iter()
            .copied()
            .filter(|t| t.agent_key.as_deref() == Some(ag.key.as_str()))
            .collect();
        let is_cur_role = ag.key == store.active_agent_key;
        let keep = is_ceo || is_role_always_visible(&ag.role) || !owned.is_empty() || is_cur_role;
        if !keep {
            continue;
        }
        let role_alert = role_has_alert(&owned);
        let (edge_cls, role_state_cls, status_text_static) = resolve_space_role_header_state(
            !owned.is_empty(),
            is_cur_role,
            store.is_agent_slot_busy(&ag.key),
            role_alert,
        );
        let nested_task_tree_html = mux::mux2_lazy(
            owned.is_empty(),
            &owned,
            |_| String::new(),
            |owned| {
                let tree = build_task_tree_nodes(owned);
                render_live_task_tree_html_with_runtime(&tree, true, &store.task_runtime_status)
            },
        );
        let chat_sessions = mux::mux2_owned(is_ceo, ceo_sessions.clone(), Vec::new());
        global_roles.push(SpaceRoleTreeNodeVm {
            key: ag.key.clone(),
            label: friendly_role_label(ag),
            is_active: is_cur_role,
            edge_cls,
            state_cls: role_state_cls,
            status_text: status_text_static.to_string(),
            nested_task_tree_html,
            chat_sessions,
            create_session_kind: is_ceo.then_some("sub"),
        });
    }
    global_roles.sort_by_key(|r| role_sort_rank(&r.key));

    projects.push(SpaceProjectTreeNodeVm {
        id: "global".to_string(),
        name: store.project_display_name(Some("global"), None),
        dot_cls: global_dot_cls,
        state_cls: global_state_cls,
        state_text: global_state_text,
        is_selected: is_ceo_active,
        is_expanded: global_is_expanded,
        priority_rank: global_priority,
        roles: global_roles,
        orphan_task_tree_html: String::new(),
        is_global: true,
    });

    for proj in &store.projects {
        let proj_active_tasks: Vec<&TaskSnapshot> = all_active_tasks
            .iter()
            .copied()
            .filter(|t| store.task_belongs_to_project(t, &proj.id))
            .collect();
        let tasks_alert = role_has_alert(&proj_active_tasks);
        let working_count = proj_active_tasks
            .iter()
            .filter(|t| store.is_task_actually_working(t))
            .count();
        let has_alert = proj.alert_count > 0 || tasks_alert;

        let is_selected = store.scene == PrimaryScene::ProjectExplicitSession
            && store.active_project_id == proj.id;
        let fold_key = format!("space_proj:{}", proj.id);
        let is_expanded = store
            .folds
            .is_open_or(&fold_key, store.is_space_project_default_open(&proj.id));
        let (priority_rank, dot_cls, state_cls, state_text) =
            resolve_space_project_header_state(has_alert, working_count, is_expanded);

        let mut sorted_agents: Vec<&AgentSessionEntry> = proj.agents.iter().collect();
        sorted_agents.sort_by_key(|a| role_sort_rank(&a.role));

        let mut assigned_task_ids = Vec::new();
        let roles: Vec<SpaceRoleTreeNodeVm> = sorted_agents
            .into_iter()
            .filter_map(|ag| {
                let owned: Vec<&TaskSnapshot> = proj_active_tasks
                    .iter()
                    .copied()
                    .filter(|t| t.agent_key.as_deref() == Some(ag.key.as_str()))
                    .collect();
                let is_cur_role = ag.key == store.active_agent_key;
                let always_visible = is_role_always_visible(&ag.role);
                let keep = always_visible || !owned.is_empty() || is_cur_role;
                keep.then(|| {
                    for t in &owned {
                        assigned_task_ids.push(t.task_id.as_str());
                    }
                    let role_alert = role_has_alert(&owned);
                    let (edge_cls, role_state_cls, status_text_static) =
                        resolve_space_role_header_state(
                            !owned.is_empty(),
                            is_cur_role,
                            store.is_agent_slot_busy(&ag.key),
                            role_alert,
                        );
                    let status_text = status_text_static.to_string();
                    let nested_task_tree_html = mux::mux2_lazy(
                        owned.is_empty(),
                        &owned,
                        |_| String::new(),
                        |owned| {
                            let tree = build_task_tree_nodes(owned);
                            render_live_task_tree_html_with_runtime(
                                &tree,
                                true,
                                &store.task_runtime_status,
                            )
                        },
                    );
                    let is_multi_role = store.is_multi_session_agent_key(&ag.key);
                    let chat_sessions = mux::mux2_lazy(
                        is_multi_role,
                        store,
                        |store| {
                            store
                                .sessions_for_agent(&ag.key)
                                .into_iter()
                                .take(12)
                                .map(|s| SpaceChatSessionItemVm {
                                    is_active: is_cur_role && s.session_id == store.active_session_id,
                                    can_archive: true,
                                    agent_key: ag.key.clone(),
                                    session_id: s.session_id,
                                    title: mux::mux2_owned(
                                        s.is_main && s.title.trim().is_empty(),
                                        "主会话".to_string(),
                                        s.title,
                                    ),
                                    has_live_task: s.has_live_task,
                                })
                                .collect()
                        },
                        |_| Vec::new(),
                    );
                    SpaceRoleTreeNodeVm {
                        key: ag.key.clone(),
                        label: friendly_role_label(ag),
                        is_active: is_cur_role,
                        edge_cls,
                        state_cls: role_state_cls,
                        status_text,
                        nested_task_tree_html,
                        chat_sessions,
                        create_session_kind: is_multi_role.then_some("new"),
                    }
                })
            })
            .collect();

        let orphan_tasks: Vec<&TaskSnapshot> = proj_active_tasks
            .iter()
            .copied()
            .filter(|t| !assigned_task_ids.contains(&t.task_id.as_str()))
            .collect();
        let orphan_task_tree_html = mux::mux2_lazy(
            orphan_tasks.is_empty(),
            &orphan_tasks,
            |_| String::new(),
            |orphan_tasks| {
                let tree = build_task_tree_nodes(orphan_tasks);
                render_live_task_tree_html_with_runtime(&tree, true, &store.task_runtime_status)
            },
        );

        projects.push(SpaceProjectTreeNodeVm {
            id: proj.id.clone(),
            name: proj.name.clone(),
            dot_cls,
            state_cls,
            state_text,
            is_selected,
            is_expanded,
            priority_rank,
            roles,
            orphan_task_tree_html,
            is_global: false,
        });
    }

    // Stable sort: Attention (0) -> Live (1) -> Idle (2); `global` stays parallel to projects.
    projects.sort_by_key(|p| p.priority_rank);

    Ok(SpaceIndexViewModel {
        account_pill_label,
        conn_icon: store.conn.profile.icon(),
        conn_dot: store.conn.status_dot(),
        global_paused: store.remote_flags.global_paused,
        projects,
        live_hydrating: store.live_hydrating,
        total_approvals_count: store.total_projected_approval_count(),
        memory_pending_count: store.memory_candidates.len(),
        online_hosts_count: store.hosts.iter().filter(|h| h.online).count().max(1),
    })
}

fn emit_chat_sessions_sublist_html(
    out: &mut String,
    agent_key: &str,
    sessions: &[SpaceChatSessionItemVm],
    create_kind: &str,
) {
    out.push_str(r#"<div class="sidebar-session-list v2-sess-list">"#);
    for s in sessions {
        let act_cls = mux::mux2(s.is_active, " is-active", "");
        let dot_cls = mux::mux2(s.has_live_task, "live", "idle");
        let arch = mux::mux2_lazy(
            s.can_archive,
            s,
            |s| {
                format!(
                    r#"<button type="button" class="v2-sess-arch" data-archive-chat-session="{}" data-chat-agent-key="{}" aria-label="归档会话" title="归档会话">×</button>"#,
                    escape_html(&s.session_id),
                    escape_html(&s.agent_key),
                )
            },
            |_| String::new(),
        );
        out.push_str(&format!(
            r#"<div class="sidebar-session-row-wrap v2-sess-row"><button type="button" class="sidebar-session-row v2-sess-btn{act_cls}" data-select-chat-session="{}" data-chat-agent-key="{}"><span class="dot {dot_cls}"></span><span class="v2-sess-title">{}</span></button>{arch}</div>"#,
            escape_html(&s.session_id),
            escape_html(&s.agent_key),
            escape_html(&s.title),
        ));
    }
    let create_label = mux::mux2(create_kind == "sub", "+ 子会话", "+ 新会话");
    out.push_str(&format!(
        r#"<button type="button" class="sidebar-session-create v2-sess-create" data-create-chat-session="{}" data-create-session-kind="{create_kind}">{create_label}</button></div>"#,
        escape_html(agent_key),
    ));
}

fn emit_role_branch_html(out: &mut String, role: &SpaceRoleTreeNodeVm) {
    let active_cls = mux::mux2(role.is_active, " is-active", "");
    let state_html = mux::mux2_lazy(
        role.status_text.is_empty(),
        role,
        |_| String::new(),
        |role| {
            format!(
                r#"<span class="node-state{}">{}</span>"#,
                role.state_cls,
                escape_html(&role.status_text)
            )
        },
    );
    out.push_str(&format!(
        r#"<div class="agent-row-wrap tree-branch {}"><button type="button" class="agent-row rail-role-btn{active_cls}" data-select-session="{}"><span>{}</span>{state_html}</button>"#,
        role.edge_cls,
        escape_html(&role.key),
        escape_html(&role.label),
    ));
    let sublist = mux::mux_opt_lazy(
        role.create_session_kind,
        |kind| {
            let mut buf = String::new();
            emit_chat_sessions_sublist_html(&mut buf, &role.key, &role.chat_sessions, kind);
            buf
        },
        String::new,
    );
    out.push_str(&sublist);
    out.push_str(&role.nested_task_tree_html);
    out.push_str("</div>");
}

fn emit_space_index_html(vm: SpaceIndexViewModel) -> Result<String, String> {
    let conn_pill = render_icon_whisper_pill(
        vm.conn_icon,
        vm.conn_dot,
        &vm.account_pill_label,
        Some(("data-route", "nav.settings.client")),
    );
    let brake_pill = mux::mux2_owned(
        vm.global_paused,
        render_count_pill("已急停 · 恢复", DotSemantic::Abnormal),
        render_count_pill("正常 · 急停", DotSemantic::Normal),
    );

    let mut out = String::with_capacity(4800);
    out.push_str(&format!(
        r#"<aside class="ha-space-index space-rail" aria-label="空间与跨机项目索引"><div class="section-head rail-head" style="display:flex;align-items:center;justify-content:space-between;gap:8px;">{conn_pill}<button type="button" class="brake-btn" data-ui-act="toggle-global-pause">{brake_pill}</button></div><div class="sidebar-scroll rail-scroll">"#
    ));

    let ap_badge = mux::mux2_lazy(
        vm.total_approvals_count > 0,
        vm.total_approvals_count,
        |n| format!(r#"<span class="node-state is-alert">{n} 待审</span>"#),
        |_| "<span>›</span>".to_string(),
    );
    out.push_str(&format!(
        r#"<div class="rail-approval-entry" style="padding:2px 6px 6px;"><button type="button" class="history-row rail-role-btn is-link" data-open-drawer="approvals"><span>审批收件箱</span>{ap_badge}</button></div>"#
    ));

    out.push_str(
        r#"<div class="section-head rail-section-label"><span>WORKSPACES</span><button type="button" class="subtle-btn rail-add-ws-btn" data-goto-panel="workspaces">+ Workspace</button></div>"#,
    );
    let online_hosts_count = vm.online_hosts_count;
    let on_global_project = vm.projects.iter().any(|p| p.is_global && p.is_selected);
    out.push_str(&mux::mux2_lazy(
        vm.projects.is_empty(),
        (&vm.projects, vm.live_hydrating),
        |(_, live_hydrating)| {
            render_empty_group_notice(mux::mux2(
                live_hydrating,
                "正在同步守护进程真实工作区与项目...",
                "当前暂无已注册项目 · 点击上方「+ Workspace」添加",
            ))
        },
        |(projects, _)| {
            let mut projects_html = String::new();
            for proj in projects {
                let head_cls = mux::mux2(proj.is_selected, " is-active", "");
                let caret = mux::mux2(proj.is_expanded, "▾", "▸");
                let fold_key = format!("space_proj:{}", proj.id);
                let esc_id = escape_html(&proj.id);
                let esc_name = escape_html(&proj.name);
                let proj_state_html = mux::mux2_lazy(
                    proj.state_text.is_empty(),
                    proj,
                    |_| String::new(),
                    |proj| {
                        format!(
                            r#"<span class="node-state{}">{}</span>"#,
                            proj.state_cls,
                            escape_html(&proj.state_text)
                        )
                    },
                );
                projects_html.push_str(&format!(
                    r#"<div class="proj-node rail-proj-wrap{head_cls}"><div class="proj-row rail-proj-head"><span class="proj-row-title rail-proj-left"><button type="button" class="caret-btn" data-toggle-fold="{}" aria-expanded="{}" aria-label="展开或收起 {esc_name}">{caret}</button><button type="button" class="proj-row-left rail-proj-left" data-select-project="{esc_id}"><span class="dot {}"></span><span class="proj-row-name rail-proj-title">{esc_name}</span></button></span>{proj_state_html}</div>"#,
                    escape_html(&fold_key),
                    proj.is_expanded,
                    proj.dot_cls
                ));
                projects_html.push_str(&mux::mux2_lazy(
                    proj.is_expanded,
                    proj,
                    |proj| {
                        let mut children = String::from(r#"<div class="proj-children tree-children">"#);
                        for role in &proj.roles {
                            emit_role_branch_html(&mut children, role);
                        }
                        children.push_str(&mux::mux2_owned(
                            proj.orphan_task_tree_html.is_empty(),
                            String::new(),
                            proj.orphan_task_tree_html.clone(),
                        ));
                        let project_links = mux::mux2_owned(
                            proj.is_global,
                            format!(
                                r#"<div class="agent-row-wrap sidebar-link-row tree-branch edge-done"><button type="button" class="agent-row rail-role-btn is-link" data-goto-panel="overview"><span>全局 Dashboard</span><span>›</span></button></div><div class="agent-row-wrap sidebar-link-row tree-branch edge-done"><button type="button" class="agent-row rail-role-btn is-link" data-goto-panel="stats"><span>监控与用量</span><span>›</span></button></div><div class="agent-row-wrap sidebar-link-row tree-branch edge-done"><button type="button" class="agent-row rail-role-btn is-link" data-goto-panel="nodes"><span>远程节点监控 ({online_hosts_count})</span><span>›</span></button></div><div class="agent-row-wrap sidebar-link-row tree-branch edge-done"><button type="button" class="agent-row rail-role-btn is-link" data-goto-panel="history"><span>全局任务历史</span><span>›</span></button></div></div>"#
                            ),
                            r#"<div class="agent-row-wrap sidebar-link-row tree-branch edge-done"><button type="button" class="agent-row rail-role-btn is-link" data-goto-panel="history"><span>任务历史</span><span>›</span></button></div><div class="agent-row-wrap sidebar-link-row tree-branch edge-done"><button type="button" class="agent-row rail-role-btn is-link" data-goto-panel="memory"><span>记忆中心</span><span>›</span></button></div></div>"#.to_string()
                        );
                        children.push_str(&project_links);
                        children
                    },
                    |_| String::new(),
                ));
                projects_html.push_str("</div>");
            }
            projects_html
        },
    ));
    out.push_str("</div>");

    let mem_hint = mux::mux2_lazy(
        vm.memory_pending_count > 0,
        vm.memory_pending_count,
        |n| format!("记忆 ({n})"),
        |_| "记忆".to_string(),
    );
    out.push_str(&format!(
        r#"<div class="space-foot"><button type="button" class="foot-mini" data-goto-panel="memory"><span>{}</span></button><button type="button" class="foot-mini" data-goto-panel="patrol"><span>巡检</span></button><button type="button" class="foot-mini" data-route="nav.settings.client" aria-label="系统配置">{}<span>设置</span></button></div></aside>"#,
        escape_html(&mem_hint),
        render_icon_svg(
            IconId::SysGear,
            13,
            mux::mux2(on_global_project, DotSemantic::None, DotSemantic::Normal)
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
        assert!(html.contains("CEO 全局总控"));
        assert!(!html.contains("(global:ceo)"));
        assert!(!html.contains("当前项目角色会话直达"));
        assert!(html.contains("HumanAgent"));
        assert!(html.contains("ZTerm 跨机终端"));
        assert!(html.contains(r#"data-select-session="global:ceo""#));
        assert!(html.contains(r#"data-select-project="humanagent""#));
        assert!(html.contains(r#"data-toggle-fold="space_proj:humanagent""#));
        assert!(html.contains(r#"data-goto-panel="history""#));
        assert!(html.contains(r#"data-ui-act="toggle-global-pause""#));
        assert!(!html.to_ascii_lowercase().contains("3b82f6"));
    }
}
