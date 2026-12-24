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

use crate::icons::{lookup_icon_by_key, render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::{
    render_count_pill, render_empty_group_notice,
    render_live_task_tree_html_with_runtime,
};
use crate::ops::{
    build_task_tree_nodes, escape_html, is_role_always_visible, is_task_currently_active,
    resolve_role_display_row, resolve_role_sidebar_label, resolve_role_taxonomy_css_class,
    resolve_space_project_header_state, resolve_space_role_header_state, resolve_task_role_badge,
    ui_l0_dom_projection, ui_l0_view_guard, ui_task_needs_human_attention, PrimaryScene,
    SpaceProjectBadgeKind, SpaceRoleBadgeKind, UiL0DomProjection, UiL0ViewGuard,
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
    pub icon: IconId,
    pub taxonomy_cls: &'static str,
    pub is_active: bool,
    pub edge_cls: &'static str,
    pub dot_cls: &'static str,
    pub state_cls: &'static str,
    pub status_text: String,
    pub badge_kind: SpaceRoleBadgeKind,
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
    pub badge_kind: SpaceProjectBadgeKind,
    pub is_selected: bool,
    pub is_expanded: bool,
    pub priority_rank: u8,
    pub roles: Vec<SpaceRoleTreeNodeVm>,
    pub orphan_task_tree_html: String,
    pub is_global: bool,
    pub cwd: String,
    pub menu_open: bool,
    pub running_count: usize,
    pub waiting_count: usize,
    pub pending_approvals: usize,
    pub peeks_html: String,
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

fn role_icon_for(role: &str) -> IconId {
    resolve_role_display_row(role)
        .and_then(|row| lookup_icon_by_key(row.icon_key))
        .map(|glyph| glyph.id)
        .unwrap_or(IconId::AgentImplicit)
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


fn worker_activity_text(task: &TaskSnapshot) -> String {
    let raw = task
        .progress_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(task.title.trim());
    let line = raw.lines().next().unwrap_or("").trim();
    let base: String = line.chars().take(48).collect();
    let with_ellipsis = mux::mux2_owned(
        line.chars().count() > 48,
        format!("{base}…"),
        base.clone(),
    );
    mux::mux2_owned(
        with_ellipsis.is_empty(),
        "处理中".to_string(),
        with_ellipsis,
    )
}

fn build_project_peeks_html(
    store: &UiV2AppStore,
    tasks: &[&TaskSnapshot],
    approvals: &[crate::store::ApprovalInboxItem],
) -> String {
    let mut out = String::new();
    let mut running: Vec<&TaskSnapshot> = tasks
        .iter()
        .copied()
        .filter(|t| store.is_task_actually_working(t))
        .collect();
    running.sort_by_key(|t| (t.parent_task_id.is_none(), t.task_id.clone()));
    for task in running.into_iter().take(2) {
        let tid = escape_html(&task.task_id);
        let (_, role_badge) = resolve_task_role_badge(task);
        let worker = escape_html(role_badge);
        let action = escape_html(&worker_activity_text(task));
        out.push_str(&format!(
            r#"<button type="button" class="ws-peek is-running" data-drill-task="{tid}"><span class="ws-peek-dot" aria-hidden="true"></span><span class="ws-peek-name">{worker}</span><span class="ws-peek-action">{action}</span></button>"#
        ));
    }
    let approval_html = mux::mux_opt_lazy(
        approvals.first(),
        |item| {
            let is_question = item.kind_tag.contains("确认");
            let cls = mux::mux2(is_question, "is-waiting", "is-approval");
            let label = mux::mux2(is_question, "待回答", "待审批");
            let title = escape_html(item.title.trim());
            let tid = escape_html(&item.id);
            let title_attr = escape_html(item.reason.trim());
            format!(
                r#"<button type="button" class="ws-peek {cls}" data-open-drawer="approvals" data-approval-id="{tid}" title="{title_attr}"><span class="ws-peek-dot" aria-hidden="true"></span><span class="ws-peek-name">{label}</span><span class="ws-peek-action">{title}</span></button>"#
            )
        },
        String::new,
    );
    out.push_str(&approval_html);
    out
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
    let global_waiting_count = global_active_tasks.len().saturating_sub(global_working_count);
    let global_is_expanded = store
        .folds
        .is_open_or("space_proj:global", true);
    let global_approvals = store.ceo_scoped_approvals();
    let global_pending_count = global_approvals.len();
    let global_peeks_html = build_project_peeks_html(store, &global_active_tasks, &global_approvals);
    let global_has_alert = ceo_dot == DotSemantic::Abnormal
        || pending_cnt > 0
        || role_has_alert(&global_active_tasks);
    let global_header = resolve_space_project_header_state(
        global_has_alert,
        global_pending_count > 0,
        global_working_count,
        global_waiting_count,
    );

    let mut global_agents: Vec<AgentSessionEntry> = store.global_agents.clone();
    mux::mux2_lazy(
        !global_agents.iter().any(|a| a.key == store.ceo_agent_key),
        &mut global_agents,
        |list| {
            list.insert(
                0,
                AgentSessionEntry {
                    key: store.ceo_agent_key.clone(),
                    role: "ceo".to_string(),
                    name: String::new(),
                    project_id: "global".to_string(),
                },
            );
        },
        |_| {},
    );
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
        mux::mux2_lazy(
            keep,
            (&mut global_roles, owned),
            |(roles, owned)| {
                let role_alert = role_has_alert(&owned);
                let role_working = owned.iter().any(|t| store.is_task_actually_working(t))
                    || store.is_agent_slot_busy(&ag.key);
                let role_waiting = !owned.is_empty() && !role_working;
                let role_header =
                    resolve_space_role_header_state(role_alert, role_working, role_waiting);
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
                roles.push(SpaceRoleTreeNodeVm {
                    key: ag.key.clone(),
                    label: resolve_role_sidebar_label(&ag.role).to_string(),
                    icon: role_icon_for(&ag.role),
                    taxonomy_cls: resolve_role_taxonomy_css_class(&ag.key),
                    is_active: is_cur_role,
                    edge_cls: role_header.edge_cls,
                    dot_cls: role_header.dot_cls,
                    state_cls: role_header.state_cls,
                    status_text: role_header.label.to_string(),
                    badge_kind: role_header.badge_kind,
                    nested_task_tree_html,
                    chat_sessions,
                    create_session_kind: is_ceo.then_some("sub"),
                });
            },
            |_| {},
        );
    }
    global_roles.sort_by_key(|r| role_sort_rank(&r.key));

    projects.push(SpaceProjectTreeNodeVm {
        id: "global".to_string(),
        name: store.project_display_name(Some("global"), None),
        dot_cls: global_header.dot_cls,
        state_cls: global_header.state_cls,
        state_text: global_header.state_text,
        badge_kind: global_header.badge_kind,
        is_selected: is_ceo_active,
        is_expanded: global_is_expanded,
        priority_rank: global_header.priority_rank,
        roles: global_roles,
        orphan_task_tree_html: String::new(),
        is_global: true,
        cwd: String::new(),
        menu_open: false,
        running_count: global_working_count,
        waiting_count: global_waiting_count,
        pending_approvals: global_pending_count,
        peeks_html: global_peeks_html,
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
        let waiting_count = proj_active_tasks.len().saturating_sub(working_count);
        let project_approvals = store.approvals_for_project(&proj.id);
        let pending_approvals = project_approvals.len();
        let has_alert = proj.alert_count > 0 || tasks_alert || pending_approvals > 0;
        let peeks_html = build_project_peeks_html(store, &proj_active_tasks, &project_approvals);

        let is_selected = store.scene == PrimaryScene::ProjectExplicitSession
            && store.active_project_id == proj.id;
        let fold_key = format!("space_proj:{}", proj.id);
        let is_expanded = store
            .folds
            .is_open_or(&fold_key, store.is_space_project_default_open(&proj.id));
        let proj_header = resolve_space_project_header_state(
            has_alert,
            pending_approvals > 0,
            working_count,
            waiting_count,
        );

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
                    let role_working = owned.iter().any(|t| store.is_task_actually_working(t))
                        || store.is_agent_slot_busy(&ag.key);
                    let role_waiting = !owned.is_empty() && !role_working;
                    let role_header =
                        resolve_space_role_header_state(role_alert, role_working, role_waiting);
                    let status_text = role_header.label.to_string();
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
                        label: resolve_role_sidebar_label(&ag.role).to_string(),
                        icon: role_icon_for(&ag.role),
                        taxonomy_cls: resolve_role_taxonomy_css_class(&ag.key),
                        is_active: is_cur_role,
                        edge_cls: role_header.edge_cls,
                        dot_cls: role_header.dot_cls,
                        state_cls: role_header.state_cls,
                        status_text,
                        badge_kind: role_header.badge_kind,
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

        let menu_open = store.folds.is_open_or(&format!("proj_menu:{}", proj.id), false);
        projects.push(SpaceProjectTreeNodeVm {
            id: proj.id.clone(),
            name: proj.name.clone(),
            dot_cls: proj_header.dot_cls,
            state_cls: proj_header.state_cls,
            state_text: proj_header.state_text,
            badge_kind: proj_header.badge_kind,
            is_selected,
            is_expanded,
            priority_rank: proj_header.priority_rank,
            roles,
            orphan_task_tree_html,
            is_global: false,
            cwd: proj.cwd.clone(),
            menu_open,
            running_count: working_count,
            waiting_count,
            pending_approvals,
            peeks_html,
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
        let act_cls = mux::mux2(s.is_active, " is-active active", "");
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
            r#"<div class="sidebar-session-row-wrap v2-sess-row"><button type="button" class="sidebar-session-row v2-sess-btn{act_cls}" data-select-chat-session="{}" data-chat-agent-key="{}"><span class="rt-dot {dot_cls}"></span><span class="sidebar-session-title v2-sess-title">{}</span></button>{arch}</div>"#,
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
    let active_cls = mux::mux2(role.is_active, " is-active active", "");
    let state_html = mux::mux2_lazy(
        role.badge_kind == SpaceRoleBadgeKind::StatusPill,
        role,
        |role| {
            format!(
                r#"<span class="node-state{}">{}</span>"#,
                role.state_cls,
                escape_html(&role.status_text)
            )
        },
        |_| String::new(),
    );
    let alert_jump_html = mux::mux2_lazy(
        role.badge_kind == SpaceRoleBadgeKind::AlertJumpButton,
        role,
        |role| {
            format!(
                r#"<button type="button" class="role-approval-jump node-state{}" data-open-drawer="approvals" title="查看待审批">{}</button>"#,
                role.state_cls,
                escape_html(&role.status_text)
            )
        },
        |_| String::new(),
    );
    let role_ic = render_icon_svg(role.icon, 15, DotSemantic::None);
    out.push_str(&format!(
        r#"<div class="agent-row-wrap tree-branch {} {}"><div class="agent-row-line"><button type="button" class="agent-row rail-role-btn{active_cls}" data-select-session="{}"><span class="role-label-wrap"><span class="role-ic" aria-hidden="true">{role_ic}</span><span class="dot {}" aria-hidden="true"></span><span class="role-label-text">{}</span></span>{state_html}</button>{alert_jump_html}</div>"#,
        role.edge_cls,
        role.taxonomy_cls,
        escape_html(&role.key),
        role.dot_cls,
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
    out.push_str(&role.nested_task_tree_html.replacen(
        r#"<div class="tree-children">"#,
        r#"<div class="tree-children role-task-tree">"#,
        1,
    ));
    out.push_str("</div>");
}

fn emit_project_node_html(proj: &SpaceProjectTreeNodeVm, _online_hosts_count: usize) -> String {
    let mut html = String::new();
    let selected_cls = mux::mux2(proj.is_selected, " selected-proj", "");
    let busy_cls = mux::mux2(
        proj.dot_cls == "live" || proj.dot_cls == "alert" || proj.dot_cls == "wait",
        " is-busy",
        "",
    );
    let expanded_cls = mux::mux2(proj.is_expanded, " expanded", " collapsed");
    let caret = mux::mux2(proj.is_expanded, "▾", "▸");
    let fold_key = format!("space_proj:{}", proj.id);
    let esc_id = escape_html(&proj.id);
    let esc_name = escape_html(&proj.name);
    let proj_state_html = mux::mux2_lazy(
        proj.badge_kind == SpaceProjectBadgeKind::Hidden,
        proj,
        |_| String::new(),
        |proj| {
            mux::mux2_lazy(
                proj.badge_kind == SpaceProjectBadgeKind::ApprovalsButton,
                proj,
                |proj| {
                    format!(
                        r#"<button type="button" class="proj-busy-badge node-state{} ws-state-badge ws-confirm-badge" data-open-drawer="approvals" data-approval-project="{esc_id}" title="查看待审批">{}</button>"#,
                        proj.state_cls,
                        escape_html(&proj.state_text)
                    )
                },
                |proj| {
                    mux::mux2_lazy(
                        proj.badge_kind == SpaceProjectBadgeKind::HistoryAlertButton,
                        proj,
                        |proj| {
                            format!(
                                r#"<button type="button" class="proj-busy-badge node-state{} ws-state-badge ws-alert-badge" data-goto-panel="history" title="查看任务历史">{}</button>"#,
                                proj.state_cls,
                                escape_html(&proj.state_text)
                            )
                        },
                        |proj| {
                            format!(
                                r#"<span class="proj-busy-badge node-state{} ws-state-badge">{}</span>"#,
                                proj.state_cls,
                                escape_html(&proj.state_text)
                            )
                        },
                    )
                },
            )
        },
    );
    let pending_badge_html = mux::mux2_lazy(
        proj.pending_approvals > 0,
        proj.pending_approvals,
        |n| {
            let ic = render_icon_svg(IconId::PanelInbox, 12, DotSemantic::None);
            format!(
                r#"<button type="button" class="ws-pending-badge" data-open-drawer="approvals" data-approval-project="{esc_id}" title="待审批 {n}" aria-label="待审批 {n}">{ic}<span>{n}</span></button>"#
            )
        },
        |_| String::new(),
    );
    let peeks_html = mux::mux2_lazy(
        proj.peeks_html.is_empty(),
        proj,
        |_| String::new(),
        |proj| format!(r#"<div class="ws-peeks">{}</div>"#, proj.peeks_html),
    );
    let proj_menu_btn = mux::mux2_lazy(
        proj.is_global,
        proj,
        |_| String::new(),
        |proj| {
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
    html.push_str(&format!(
        r#"<div class="proj-node rail-proj-wrap{selected_cls}{busy_cls}{expanded_cls}"><div class="proj-row rail-proj-head"><span class="proj-row-title rail-proj-left"><button type="button" class="caret-btn" data-toggle-fold="{}" aria-expanded="{}" aria-label="展开或收起 {esc_name}">{caret}</button><button type="button" class="proj-row-left rail-proj-left" data-select-project="{esc_id}"><span class="proj-folder-icon" aria-hidden="true">{proj_folder_icon}</span><span class="proj-row-name rail-proj-title">{esc_name}</span></button></span><span class="proj-row-right">{proj_state_html}{pending_badge_html}{proj_menu_btn}</span></div>{peeks_html}"#,
        escape_html(&fold_key),
        proj.is_expanded,
    ));
    let menu_html = mux::mux2_lazy(
        proj.is_global || !proj.menu_open,
        proj,
        |_| String::new(),
        |proj| {
            let esc_cwd = escape_html(&proj.cwd);
            let confirm = escape_html(&format!(
                "确定删除项目「{}」？关联运行中的任务会被停止，此操作不可撤销。",
                proj.name
            ));
            format!(
                r#"<div class="proj-action-menu" data-project-menu="{esc_id}"><label><span>项目名称</span><input type="text" data-proj-field="name" value="{esc_name}" placeholder="项目名称"></label><label><span>工作目录</span><input type="text" data-proj-field="cwd" value="{esc_cwd}" placeholder="/path/to/project"></label><div class="proj-action-buttons"><button type="button" class="subtle-btn" data-bop-form="sidebar-proj-update:{esc_id}">保存</button><button type="button" class="proj-delete-btn" data-bop="project:{esc_id}:delete" data-bop-arg1="force" data-bop-confirm="{confirm}">删除</button></div></div>"#
            )
        },
    );
    html.push_str(&menu_html);
    html.push_str(&mux::mux2_lazy(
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
            let history_ic = render_icon_svg(IconId::PanelHistory, 14, DotSemantic::None);
            let memory_ic = render_icon_svg(IconId::PanelMemory, 14, DotSemantic::None);
            children.push_str(&mux::mux2_owned(
                proj.is_global,
                format!(
                    r#"<button type="button" class="history-row" data-goto-panel="history"><span class="nav-row-left">{history_ic}<span>任务历史</span></span></button><button type="button" class="history-row" data-goto-panel="memory"><span class="nav-row-left">{memory_ic}<span>记忆中心</span></span></button>"#
                ),
                String::new(),
            ));
            children.push_str("</div>");
            children
        },
        |_| String::new(),
    ));
    html.push_str("</div>");
    html
}

fn emit_space_index_html(vm: SpaceIndexViewModel) -> Result<String, String> {
    let brake_title = mux::mux2(
        vm.global_paused,
        "恢复全部运行",
        "长按全部停止",
    );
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
    let ap_badge = mux::mux2_lazy(
        vm.total_approvals_count > 0,
        vm.total_approvals_count,
        |n| format!(r#"<span class="proj-busy-badge waiting">{n}</span>"#),
        |_| String::new(),
    );
    let acct_ic = render_icon_svg(IconId::SysAccount, 15, DotSemantic::None);
    let inbox_ic = render_icon_svg(IconId::PanelInbox, 15, DotSemantic::None);
    let overview_ic = render_icon_svg(IconId::PanelOverview, 15, DotSemantic::None);
    let stats_ic = render_icon_svg(IconId::PanelStats, 15, DotSemantic::None);
    let nodes_ic = render_icon_svg(IconId::PanelNodes, 15, DotSemantic::None);
    let plus_ic = render_icon_svg(IconId::ActPlus, 14, DotSemantic::None);
    let mut out = String::with_capacity(4800);
    out.push_str(r#"<aside class="ha-space-index space-rail" aria-label="空间与跨机项目索引">"#);
    out.push_str(r#"<div class="section-head"><span>GLOBAL</span></div><div class="proj-list" id="global-proj-list">"#);
    out.push_str(&format!(
        r#"<div class="account-entry-card logged-in"><div class="account-entry-info"><span class="acct-dot ok"></span><div class="account-entry-text"><div class="account-entry-title">{}</div><div class="muted" style="font-size:10px;">跨机在线 {}</div></div></div><button type="button" class="subtle-btn icon-only-btn" data-route="nav.settings.client" title="账号与连接" aria-label="账号">{acct_ic}</button></div>"#,
        escape_html(&vm.account_pill_label),
        vm.online_hosts_count,
    ));
    let pulse_html = mux::mux2(
        vm.global_paused,
        "",
        r#"<span class="pulse-dot"></span>"#,
    );
    out.push_str(&format!(
        r#"<div class="agent-stop-panel{}"><div class="agent-stop-panel-meta" style="gap:6px;flex-wrap:wrap;"><span class="agent-stop-title">本机 · {pulse_html}活跃推理</span><button type="button" class="{}" data-ui-act="toggle-global-pause" title="{brake_title}" aria-label="{brake_title}">{brake_ic}</button></div></div>"#,
        mux::mux2(vm.global_paused, " has-live", ""),
        brake_cls,
    ));
    let (global_projects, workspace_projects): (Vec<_>, Vec<_>) =
        vm.projects.into_iter().partition(|p| p.is_global);
    for proj in &global_projects {
        out.push_str(&emit_project_node_html(proj, vm.online_hosts_count));
    }
    out.push_str(&format!(
        r#"<div class="proj-node needs-attention" style="margin-top:6px;"><button type="button" class="history-row needs-attention" data-open-drawer="approvals" title="审批收件箱" aria-label="审批收件箱"><span class="nav-row-left">{inbox_ic}<span>审批收件箱</span></span>{ap_badge}</button></div>"#
    ));
    out.push_str(&format!(
        r#"<div class="proj-node" style="margin-top:4px;"><button type="button" class="history-row" data-goto-panel="overview" title="全局 Dashboard" aria-label="全局 Dashboard"><span class="nav-row-left">{overview_ic}<span>全局 Dashboard</span></span></button></div><div class="proj-node" style="margin-top:4px;"><button type="button" class="history-row" data-goto-panel="stats" title="监控与用量" aria-label="监控与用量"><span class="nav-row-left">{stats_ic}<span>监控与用量</span></span></button></div><div class="proj-node" style="margin-top:4px;"><button type="button" class="history-row" data-goto-panel="nodes" title="远程节点监控" aria-label="远程节点监控"><span class="nav-row-left">{nodes_ic}<span>远程节点监控</span></span></button></div>"#
    ));
    out.push_str(&format!(
        r#"</div><div class="section-head"><span>WORKSPACES</span><button type="button" class="subtle-btn icon-only-btn" data-goto-panel="workspaces" title="添加 Workspace" aria-label="+ Workspace">{plus_ic}</button></div><div id="workspace-tree" class="ws-tree"><div class="proj-list ws-flat-list">"#
    ));
    out.push_str(&mux::mux2_lazy(
        workspace_projects.is_empty(),
        (&workspace_projects, vm.live_hydrating),
        |(_, live_hydrating)| {
            mux::mux2_lazy(
                live_hydrating,
                (),
                |_| render_empty_group_notice("正在同步守护进程真实工作区与项目..."),
                |_| render_empty_group_notice("当前暂无已注册项目 · 点击上方「+ Workspace」添加"),
            )
        },
        |(projs, _)| {
            let mut buf = String::new();
            for proj in projs.iter() {
                buf.push_str(&emit_project_node_html(proj, vm.online_hosts_count));
            }
            buf
        },
    ));
    out.push_str(r#"</div></div></aside>"#);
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

    #[test]
    fn pending_confirm_badges_are_clickable_approval_entry_buttons() {
        let mut store = UiV2AppStore::new(392);
        store.apply_action(crate::store::UiV2Action::SelectProject { project_id: "humanagent".into() }).unwrap();
        let html = render_space_index_chip(&store).unwrap();
        assert!(html.contains(r#"data-open-drawer="approvals""#), "pending badges must open approval inbox");
        assert!(html.contains(r#"class="ws-pending-badge" data-open-drawer="approvals""#), "pending count badge must be a button");
        assert!(!html.contains(r#"<span class="ws-pending-badge""#), "pending count badge must not be a dead span");
        assert!(html.contains("data-drill-task="), "worker peeks/tasks must open task detail");
    }

    #[test]
    fn stale_waiting_state_without_approvals_is_rendered_as_clickable_alert() {
        let header = resolve_space_project_header_state(true, false, 0, 0);
        let vm = SpaceProjectTreeNodeVm {
            id: "global".into(),
            name: "全局总控".into(),
            dot_cls: header.dot_cls,
            state_cls: header.state_cls,
            state_text: header.state_text,
            badge_kind: header.badge_kind,
            is_selected: true,
            is_expanded: true,
            priority_rank: header.priority_rank,
            roles: Vec::new(),
            orphan_task_tree_html: String::new(),
            is_global: true,
            cwd: String::new(),
            menu_open: false,
            running_count: 0,
            waiting_count: 0,
            pending_approvals: 0,
            peeks_html: String::new(),
        };
        let html = emit_project_node_html(&vm, 0);
        assert!(!html.contains(">待确认<"), "no pending approvals must not render 待确认: {html}");
        assert!(html.contains(">异常<"), "stale alert must render 异常: {html}");
        assert!(html.contains(r#"data-goto-panel="history""#), "stale alert must remain clickable: {html}");
        assert!(html.contains(r#"class="proj-busy-badge node-state is-alert ws-state-badge ws-alert-badge""#));
        assert!(!html.contains(r#"data-open-drawer="approvals""#), "no dead approval entry for stale alert: {html}");
    }
}
