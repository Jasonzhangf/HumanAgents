//! Tier-2 Composite Surface Chip `C2 SpaceIndexChip` (`O12 UiCircuit2 + MC01 + MC07`).
//!
//! Left rail shows Sessions only: pinned CEO row, compact search + new bar, project groups with
//! local session filtering and capped history expansion, and a fixed platform capability footer.
//! Worker / sub-task nesting is intentionally kept out of the left rail; it lives inside
//! the active Session as a second-layer Workers view.

// @chip:circuit-pure

use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::render_empty_group_notice;
use crate::ops::{
    escape_html, is_remote_ui_only_client, is_storage_bridge_client, ui_l0_dom_projection,
    ui_l0_view_guard, PrimaryScene, UiL0DomProjection, UiL0ViewGuard, UiV2ChipPolicyTable,
    UI_V2_CHIP_POLICY_TABLE,
};
use crate::store::{ChatSessionSummary, SessionSearchHit, UiV2AppStore};
use ha_types::circuit_ops::{mux2_lazy, on_some, when};
use pipeline_runtime::ontology::{CompositeChip, Effect};
use pipeline_runtime::operators::mux;

const HISTORY_COLLAPSED_LIMIT: usize = 5;

#[derive(Debug, Clone)]
pub struct SessionRowVm {
    pub session_id: String,
    pub agent_key: String,
    pub is_tech_master: bool,
    pub updated_at: String,
    pub title: String,
    pub preview: String,
    pub is_active: bool,
    pub is_search_highlight: bool,
    pub dot_cls: &'static str,
    pub has_unreviewed: bool,
    pub worker_count: usize,
    pub waiting_count: usize,
    pub timer_count: usize,
    pub pending_count: usize,
    pub is_history: bool,
    pub archived: bool,
    pub can_swipe_manage: bool,
    pub relative_age: String,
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
    pub max_concurrency: u32,
    pub worker_count: usize,
    pub unlisted_worker_count: usize,
    pub waiting_count: usize,
    pub unlisted_waiting_count: usize,
    pub scheduled_count: usize,
    pub has_live_execution: bool,
    pub pending_count: usize,
    pub unreviewed_count: usize,
    pub history_expanded: bool,
    pub sessions: Vec<SessionRowVm>,
    pub tech_master_sessions: Vec<SessionRowVm>,
}

#[derive(Debug, Clone)]
pub struct SpaceIndexViewModel {
    pub account_pill_label: String,
    pub online_hosts_count: usize,
    pub global_paused: bool,
    pub low_power_mode: bool,
    pub live_hydrating: bool,
    pub is_android_client: bool,
    pub is_remote_ui_only: bool,
    pub ceo: Option<ProjectSessionsVm>,
    pub projects: Vec<ProjectSessionsVm>,
}

fn project_explicit_agent_key(project_id: &str) -> String {
    format!("{project_id}:explicit")
}

fn format_session_relative_age(updated_at: &str, now_ms: i64) -> String {
    let ts_opt = UiV2AppStore::parse_timestamp_ms(updated_at);
    let valid = now_ms > 0 && ts_opt.is_some();
    mux::mux2_lazy(
        valid,
        (),
        |_| {
            let ts_ms = ts_opt.unwrap_or(now_ms);
            let diff_secs = now_ms.saturating_sub(ts_ms).max(0) / 1000;
            let mins = format!("{}m", (diff_secs / 60).max(1));
            let hours = format!("{}h", (diff_secs / 3600).max(1));
            let days = format!("{}d", (diff_secs / 86_400).max(1));
            let months = format!("{}mo", (diff_secs / (86_400 * 30)).max(1));
            mux::priority_mux(
                [
                    (diff_secs < 60, "刚刚"),
                    (diff_secs < 3600, mins.as_str()),
                    (diff_secs < 86_400, hours.as_str()),
                    (diff_secs < 86_400 * 30, days.as_str()),
                ],
                months.as_str(),
            )
            .to_string()
        },
        |_| String::new(),
    )
}

fn session_rows_for_agent(
    store: &UiV2AppStore,
    agent_key: &str,
    project_id: &str,
    _worker_count: usize,
    _pending_count: usize,
) -> Vec<SessionRowVm> {
    let mut sessions: Vec<ChatSessionSummary> = store
        .sessions_by_agent
        .get(agent_key)
        .cloned()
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
    let highlight_sid = store.search_highlight_session_id.as_deref();
    let mut rows: Vec<SessionRowVm> = sessions
        .into_iter()
        .map(|s| {
            let is_main = s.is_main || s.session_id == main_id;
            let workers = mux::mux2(
                is_global_scope,
                0,
                store.count_working_workers_for_session(project_id, agent_key, &s.session_id),
            );
            let waiting = mux::mux2(
                is_global_scope,
                0,
                store.count_waiting_online_tasks_for_session(project_id, agent_key, &s.session_id),
            );
            let timer_count = mux::mux2(
                is_global_scope,
                0,
                store.count_timer_online_tasks_for_session(project_id, agent_key, &s.session_id),
            );
            let pending = mux::mux2(
                is_global_scope,
                0,
                store.count_pending_approvals_for_session(
                    project_id,
                    agent_key,
                    &s.session_id,
                    is_main,
                ),
            );
            let has_live = !s.archived
                && (workers > 0
                    || store.session_has_live_execution(agent_key, &s.session_id)
                    || (!store.live_tasks_hydrated && s.has_live_task));
            let has_standby_or_timer = !s.archived && !has_live && (waiting > 0 || timer_count > 0);
            let is_active = store.active_agent_key == agent_key
                && store.active_session_id == s.session_id
                && store.active_center_tab != "board";
            let has_unreviewed = !s.archived
                && store.session_has_unreviewed_completion(
                    agent_key,
                    &s.session_id,
                    &s.updated_at,
                    &s.last_message_preview,
                    has_live || has_standby_or_timer,
                    is_active,
                );
            let dot_cls = mux::priority_mux(
                [
                    (pending > 0, "alert"),
                    (has_live, "live"),
                    (waiting > 0, "wait"),
                    (has_unreviewed, "unread"),
                ],
                "idle",
            );
            let preview_raw = s.last_message_preview.trim();
            let preview_short: String = preview_raw.chars().take(26).collect();
            let preview = mux::mux2_owned(
                preview_raw.chars().count() > 26,
                format!("{preview_short}…"),
                preview_short,
            );
            let is_search_highlight = highlight_sid == Some(s.session_id.as_str());
            let is_tech_master = store.is_tech_master_mode_for_agent(agent_key);
            let archived = s.archived;
            let can_swipe_manage = !(store.is_ceo_agent_key(agent_key) && is_main);
            let relative_age = format_session_relative_age(&s.updated_at, store.boot_now_ms);
            SessionRowVm {
                session_id: s.session_id,
                agent_key: agent_key.to_string(),
                is_tech_master,
                updated_at: s.updated_at,
                title: mux::mux2_owned(
                    s.title.trim().is_empty(),
                    "主会话".to_string(),
                    s.title.clone(),
                ),
                preview,
                is_active,
                is_search_highlight,
                dot_cls,
                has_unreviewed,
                worker_count: workers,
                waiting_count: waiting,
                timer_count,
                pending_count: pending,
                is_history: archived
                    || (!s.is_main && !has_live && !has_standby_or_timer && !has_unreviewed && !is_active),
                archived,
                can_swipe_manage,
                relative_age,
            }
        })
        .collect();
    rows.sort_by(|a, b| session_row_rank(b).cmp(&session_row_rank(a)));
    rows
}

fn visible_session_sum_by(
    sessions: &[SessionRowVm],
    tech_master_sessions: &[SessionRowVm],
    history_expanded: bool,
    f: impl Fn(&SessionRowVm) -> usize,
) -> usize {
    let mut filtered: Vec<&SessionRowVm> = sessions
        .iter()
        .chain(tech_master_sessions.iter())
        .filter(|r| !r.archived)
        .collect();
    filtered.sort_by(|a, b| {
        session_row_rank(b)
            .cmp(&session_row_rank(a))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });
    let online_sum: usize = filtered
        .iter()
        .copied()
        .filter(|r| !r.is_history)
        .map(&f)
        .sum();
    let history: Vec<&SessionRowVm> = filtered
        .iter()
        .copied()
        .filter(|r| r.is_history)
        .collect();
    let visible_len = mux::mux2(
        history_expanded || history.len() <= HISTORY_COLLAPSED_LIMIT,
        history.len(),
        HISTORY_COLLAPSED_LIMIT,
    );
    let history_sum: usize = history
        .iter()
        .take(visible_len)
        .copied()
        .map(&f)
        .sum();
    online_sum.saturating_add(history_sum)
}

fn visible_session_worker_sum(
    sessions: &[SessionRowVm],
    tech_master_sessions: &[SessionRowVm],
    history_expanded: bool,
) -> usize {
    visible_session_sum_by(sessions, tech_master_sessions, history_expanded, |r| r.worker_count)
}

fn visible_session_waiting_sum(
    sessions: &[SessionRowVm],
    tech_master_sessions: &[SessionRowVm],
    history_expanded: bool,
) -> usize {
    visible_session_sum_by(sessions, tech_master_sessions, history_expanded, |r| r.waiting_count)
}

fn project_space_index_vm(store: &UiV2AppStore) -> Result<SpaceIndexViewModel, String> {
    let online_hosts_count = store.hosts.iter().filter(|h| h.online).count().max(1);
    let dist = crate::ops::build_global_workers_distribution(store);
    let ceo_key = mux::mux2_owned(
        store.ceo_agent_key.trim().is_empty(),
        "global:ceo".to_string(),
        store.ceo_agent_key.clone(),
    );
    let ceo_pending = store.ceo_pending_approval_count();
    let ceo_worker_count = dist.ceo_running_count();
    let ceo_waiting_count = dist.ceo_waiting_count();
    let ceo_sessions = session_rows_for_agent(store, &ceo_key, "global", ceo_worker_count, ceo_pending);
    let ceo_unreviewed_count = ceo_sessions.iter().filter(|s| s.has_unreviewed).count();
    let ceo = ProjectSessionsVm {
        id: "global".to_string(),
        name: "CEO".to_string(),
        is_global: true,
        cwd: String::new(),
        is_selected: store.scene == PrimaryScene::CeoOriginHome,
        is_expanded: false,
        menu_open: false,
        max_concurrency: 0,
        worker_count: ceo_worker_count,
        unlisted_worker_count: ceo_worker_count,
        waiting_count: ceo_waiting_count,
        unlisted_waiting_count: ceo_waiting_count,
        scheduled_count: store.project_scheduled_count("global").max(dist.ceo_timer_task_count()),
        has_live_execution: ceo_worker_count > 0,
        pending_count: ceo_pending,
        unreviewed_count: ceo_unreviewed_count,
        history_expanded: false,
        sessions: ceo_sessions,
        tech_master_sessions: Vec::new(),
    };

    let upgrade_pending_global = store.pending_upgrade_request_count();
    let mut projects: Vec<ProjectSessionsVm> = Vec::with_capacity(store.projects.len());
    for proj in &store.projects {
        let agent_key = project_explicit_agent_key(&proj.id);
        let worker_count = dist.project_running_count(&proj.id);
        let waiting_count = dist.project_waiting_count(&proj.id);
        let pending_count = store.approvals_for_project(&proj.id).len();
        let sessions = session_rows_for_agent(
            store,
            &agent_key,
            &proj.id,
            worker_count,
            pending_count,
        );
        let tech_master_sessions = mux::mux2_lazy(
            proj.is_self_source,
            (),
            |_| {
                let tm_key = format!("{}:tech_master", proj.id);
                session_rows_for_agent(store, &tm_key, &proj.id, 0, 0)
            },
            |_| Vec::new(),
        );
        let history_expanded = store.expanded_history_projects.contains(&proj.id);
        let shown_session_workers =
            visible_session_worker_sum(&sessions, &tech_master_sessions, history_expanded);
        let unlisted_worker_count = worker_count.saturating_sub(shown_session_workers);
        let shown_session_waiting =
            visible_session_waiting_sum(&sessions, &tech_master_sessions, history_expanded);
        let unlisted_waiting_count = waiting_count.saturating_sub(shown_session_waiting);
        let upgrade_pending_count = mux::mux2(proj.is_self_source, upgrade_pending_global, 0);
        let name = store.project_display_name(Some(&proj.id), None);
        let fold_key = format!("space_proj:{}", proj.id);
        let is_selected = store.scene != PrimaryScene::CeoOriginHome
            && store.active_project_id == proj.id;
        let has_live_execution = store.project_has_live_execution(&proj.id)
            || worker_count > 0
            || sessions.iter().any(|s| !s.archived && s.dot_cls == "live")
            || tech_master_sessions.iter().any(|s| !s.archived && s.dot_cls == "live");
        let raw_unreviewed_count = sessions.iter().filter(|s| s.has_unreviewed).count()
            + tech_master_sessions.iter().filter(|s| s.has_unreviewed).count();
        let timer_task_count = dist.project_timer_task_count(&proj.id);
        let scheduled_count = store.project_scheduled_count(&proj.id).max(timer_task_count);
        let unreviewed_count = mux::mux2(
            worker_count > 0 || waiting_count > 0 || timer_task_count > 0 || has_live_execution,
            0,
            raw_unreviewed_count,
        );
        let default_expanded = store.is_space_project_default_open(&proj.id)
            || has_live_execution
            || waiting_count > 0
            || timer_task_count > 0
            || pending_count > 0
            || upgrade_pending_count > 0
            || unreviewed_count > 0;
        projects.push(ProjectSessionsVm {
            id: proj.id.clone(),
            name,
            is_global: false,
            cwd: proj.cwd.clone(),
            is_selected,
            is_expanded: store.folds.is_open_or(&fold_key, default_expanded),
            menu_open: store.folds.is_open(&format!("proj_menu:{}", proj.id)),
            max_concurrency: proj.max_concurrency.max(1),
            worker_count,
            unlisted_worker_count,
            waiting_count,
            unlisted_waiting_count,
            scheduled_count,
            has_live_execution,
            pending_count,
            unreviewed_count,
            history_expanded,
            sessions,
            tech_master_sessions,
        });
    }

    let account_pill_label = store
        .hosts
        .iter()
        .find(|h| h.host_id == store.conn.connected_host_id)
        .or_else(|| store.hosts.iter().find(|h| h.is_self))
        .map(|h| {
            let name = h.display_name.trim();
            mux::mux2_owned(
                name.is_empty() || name.eq_ignore_ascii_case("localhost"),
                "本机回环直连".to_string(),
                format!("{name} · {}", mux::mux2(h.is_self, "本机", "远端")),
            )
        })
        .unwrap_or_else(|| "本机回环直连".to_string());

    Ok(SpaceIndexViewModel {
        account_pill_label,
        online_hosts_count,
        global_paused: store.remote_flags.global_paused,
        low_power_mode: store.remote_flags.low_power_mode,
        live_hydrating: store.live_hydrating,
        is_android_client: is_storage_bridge_client(&store.bootstrap),
        is_remote_ui_only: is_remote_ui_only_client(&store.bootstrap),
        ceo: Some(ceo),
        projects,
    })
}

fn render_proj_count_badge(enabled: bool, count: usize, render: impl FnOnce(usize) -> String) -> String {
    mux::mux2_lazy(enabled, count, render, |_| String::new())
}

fn proj_schedule_badge_html(proj: &ProjectSessionsVm) -> String {
    render_proj_count_badge(proj.scheduled_count > 0, proj.scheduled_count, |n| {
        let ic = render_icon_svg(IconId::ActSchedule, 12, DotSemantic::None);
        format!(
            r#"<span class="proj-schedule-badge" title="有 {n} 个定时任务" aria-label="定时 {n}">{ic}<span>定时 {n}</span></span>"#
        )
    })
}

fn project_state_html(proj: &ProjectSessionsVm) -> String {
    mux::priority_mux_lazy(
        proj,
        [
            (
                !proj.is_expanded && proj.worker_count > 0,
                |p: &ProjectSessionsVm| {
                    format!(
                        r#"<span class="proj-busy-badge node-state ws-state-badge is-live"><span class="dot live" aria-hidden="true"></span>{} workers</span>"#,
                        p.worker_count
                    )
                },
            ),
            (
                !proj.is_expanded && proj.waiting_count > 0,
                |p: &ProjectSessionsVm| {
                    format!(
                        r#"<span class="proj-busy-badge node-state ws-state-badge is-standby"><span class="dot idle" aria-hidden="true"></span>后台待命 {}</span>"#,
                        p.waiting_count
                    )
                },
            ),
            (
                proj.is_expanded && proj.unlisted_worker_count > 0,
                |p: &ProjectSessionsVm| {
                    format!(
                        r#"<span class="proj-busy-badge node-state ws-state-badge is-live"><span class="dot live" aria-hidden="true"></span>后台 +{}</span>"#,
                        p.unlisted_worker_count
                    )
                },
            ),
            (
                proj.is_expanded && proj.worker_count > 0,
                |_: &ProjectSessionsVm| String::new(),
            ),
            (
                proj.has_live_execution,
                |_: &ProjectSessionsVm| String::from(r#"<span class="proj-busy-badge node-state ws-state-badge is-live"><span class="dot live" aria-hidden="true"></span>运行中</span>"#),
            ),
            (
                proj.is_expanded && proj.unlisted_waiting_count > 0,
                |p: &ProjectSessionsVm| {
                    format!(
                        r#"<span class="proj-busy-badge node-state ws-state-badge is-standby"><span class="dot idle" aria-hidden="true"></span>后台待命 {}</span>"#,
                        p.unlisted_waiting_count
                    )
                },
            ),
            (
                proj.is_expanded && proj.waiting_count > 0,
                |_: &ProjectSessionsVm| String::new(),
            ),
        ],
        |p: &ProjectSessionsVm| {
            mux::mux2_lazy(
                p.unreviewed_count > 0,
                (),
                |_| String::from(r#"<span class="proj-busy-badge node-state ws-state-badge is-unread"><span class="dot unread" aria-hidden="true"></span>已完成</span>"#),
                |_| String::new(),
            )
        },
    )
}

fn project_pending_badge_html(proj: &ProjectSessionsVm) -> String {
    render_proj_count_badge(proj.pending_count > 0, proj.pending_count, |n| {
        let esc_id = escape_html(&proj.id);
        let ic = render_icon_svg(IconId::PanelInbox, 12, DotSemantic::None);
        format!(
            r#"<button type="button" class="ws-pending-badge" data-open-drawer="approvals" data-approval-project="{esc_id}" title="待审批 {n}" aria-label="待审批 {n}">{ic}<span>{n}</span></button>"#
        )
    })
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
            let max_c = proj.max_concurrency.max(1);
            let online_c = proj.worker_count;
            let confirm = escape_html(&format!(
                "确定删除项目「{}」？关联运行中的任务会被停止，此操作不可撤销。",
                proj.name
            ));
            format!(
                r#"<div class="proj-action-menu" data-project-menu="{esc_id}"><label><span>项目名称</span><input type="text" data-proj-field="name" value="{esc_name}" placeholder="项目名称"></label><label><span>工作目录</span><input type="text" data-proj-field="cwd" value="{esc_cwd}" placeholder="/path/to/project"></label><label><span class="proj-conc-label"><span>总在线并发上限</span><span class="tabular">在线 {online_c} / {max_c}</span></span><input type="number" min="1" max="32" step="1" data-proj-field="max_concurrency" value="{max_c}"><span class="proj-conc-hint">交互 Agent + Lead + Worker 总在线并发路数（仅计在线，下调不强杀已有任务）</span></label><div class="proj-action-buttons"><button type="button" class="subtle-btn" data-bop-form="sidebar-proj-update:{esc_id}">保存</button><button type="button" class="proj-delete-btn" data-bop="project:{esc_id}:delete" data-bop-arg1="force" data-bop-confirm="{confirm}">删除</button></div></div>"#
            )
        },
    )
}

fn render_session_worker_badge(row: &SessionRowVm) -> String {
    let pending_badge = mux::mux2_lazy(
        row.pending_count > 0,
        (),
        |_| {
            format!(
                r#"<span class="worker-badge is-wait"><span class="dot alert" aria-hidden="true"></span>{} 待审批</span>"#,
                row.pending_count
            )
        },
        |_| String::new(),
    );
    let worker_badge = mux::mux2_lazy(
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
        |_| String::new(),
    );
    let standby_badge = mux::mux2_lazy(
        row.waiting_count > 0,
        (),
        |_| {
            format!(
                r#"<span class="worker-badge is-standby"><span class="dot idle" aria-hidden="true"></span>后台待命 {}</span>"#,
                row.waiting_count
            )
        },
        |_| String::new(),
    );
    let timer_badge = mux::mux2_lazy(
        row.timer_count > 0,
        row.timer_count,
        |n| format!(r#"<span class="worker-badge is-timer">定时 {n}</span>"#),
        |_| String::new(),
    );
    format!("{pending_badge}{worker_badge}{standby_badge}{timer_badge}")
}

fn render_session_right_slot(row: &SessionRowVm) -> String {
    let age_html = mux::mux2_lazy(
        row.relative_age.is_empty(),
        (),
        |_| String::new(),
        |_| format!(r#"<span class="session-age tabular">{}</span>"#, escape_html(&row.relative_age)),
    );
    let inner = mux::priority_mux(
        [
            (row.archived, r#"<span class="session-arch-tag">已归档</span>"#),
            (row.dot_cls == "alert", r#"<span class="dot alert" aria-label="待审批"></span>"#),
            (row.dot_cls == "live", r#"<span class="dot live" aria-label="进行中"></span>"#),
            (row.dot_cls == "wait", r#"<span class="dot wait" aria-label="等待中"></span>"#),
            (row.dot_cls == "unread", r#"<span class="dot unread" aria-label="未读更新"></span>"#),
        ],
        age_html.as_str(),
    );
    format!(r#"<span class="session-right-slot">{inner}</span>"#)
}

fn session_row_rank(r: &SessionRowVm) -> u8 {
    mux::priority_mux(
        [
            (r.dot_cls == "alert", 5u8),
            (r.dot_cls == "live", 4u8),
            (r.dot_cls == "wait", 3u8),
            (r.has_unreviewed, 2u8),
            (!r.is_history, 1u8),
        ],
        0u8,
    )
}

fn session_row_html(row: &SessionRowVm) -> String {
    let esc_sid = escape_html(&row.session_id);
    let esc_agent = escape_html(&row.agent_key);
    let esc_title = escape_html(&row.title);
    let selected_cls = mux::mux2(row.is_active, " is-selected", "");
    let hit_cls = mux::mux2(row.is_search_highlight, " is-search-hit", "");
    let archived_cls = mux::mux2(row.archived, " is-archived", "");
    let aria_current = mux::mux2(row.is_active, "true", "false");
    let icon_html = mux::mux2_lazy(
        row.is_tech_master,
        (),
        |_| {
            let tm_ic = render_icon_svg(IconId::AgentTechMaster, 17, DotSemantic::None);
            format!(r#"<span class="session-ic" aria-hidden="true">{tm_ic}</span>"#)
        },
        |_| String::new(),
    );
    let right_slot = render_session_right_slot(row);
    let show_foot = !row.archived
        && (row.worker_count > 0
            || row.waiting_count > 0
            || row.timer_count > 0
            || row.pending_count > 0);
    let foot_html = mux::mux2_lazy(
        show_foot,
        (),
        |_| {
            let worker_badge = render_session_worker_badge(row);
            let role_tag = mux::mux2(row.is_tech_master, "交互 · 技术大师", "交互");
            format!(r#"<span class="session-foot"><span class="session-sub">{role_tag}</span>{worker_badge}</span>"#)
        },
        |_| String::new(),
    );
    let main_btn = format!(
        r#"<button type="button" class="session-row{selected_cls}{hit_cls}{archived_cls}" data-select-chat-session="{esc_sid}" data-chat-agent-key="{esc_agent}" data-nav="session" aria-current="{aria_current}"><span class="session-main">{icon_html}<span class="session-title">{esc_title}</span>{right_slot}</span>{foot_html}</button>"#,
    );
    let inline_restore = mux::mux2_lazy(
        row.archived,
        (),
        |_| {
            format!(
                r#"<button type="button" class="session-restore-inline" data-restore-chat-session="{esc_sid}" data-chat-agent-key="{esc_agent}" aria-label="恢复会话">恢复</button>"#
            )
        },
        |_| String::new(),
    );
    mux::mux2_lazy(
        row.can_swipe_manage,
        main_btn,
        |btn_html| {
            let primary_action = mux::mux2_lazy(
                row.archived,
                (),
                |_| {
                    format!(
                        r#"<button type="button" class="session-swipe-btn is-restore" data-restore-chat-session="{esc_sid}" data-chat-agent-key="{esc_agent}" aria-label="恢复会话">恢复</button>"#
                    )
                },
                |_| {
                    format!(
                        r#"<button type="button" class="session-swipe-btn is-archive" data-archive-chat-session="{esc_sid}" data-chat-agent-key="{esc_agent}" aria-label="归档会话">归档</button>"#
                    )
                },
            );
            format!(
                r#"<div class="session-swipe-item{archived_cls}" data-session-swipe-key="{esc_agent}#{esc_sid}"><div class="session-swipe-actions">{primary_action}<button type="button" class="session-swipe-btn is-delete" data-delete-chat-session="{esc_sid}" data-chat-agent-key="{esc_agent}" aria-label="删除会话">删除</button></div><div class="session-swipe-foreground">{btn_html}{inline_restore}</div></div>"#
            )
        },
        |btn_html| btn_html,
    )
}

fn emit_ceo_pin_html(ceo: &ProjectSessionsVm) -> String {
    let active_cls = mux::mux2(ceo.is_selected, " is-active", "");
    let dot_cls = mux::mux2(ceo.pending_count > 0, "dot alert", "dot live");
    let preview_raw = ceo
        .sessions
        .first()
        .map(|s| s.preview.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("全局总控");
    let esc_preview = escape_html(preview_raw);
    let ceo_state = mux::priority_mux_lazy(
        ceo,
        [
            (
                ceo.worker_count > 0,
                |c: &ProjectSessionsVm| {
                    format!(
                        r#"<span class="proj-busy-badge node-state ws-state-badge is-live"><span class="dot live" aria-hidden="true"></span>{} workers</span>"#,
                        c.worker_count
                    )
                },
            ),
            (
                ceo.waiting_count > 0,
                |c: &ProjectSessionsVm| {
                    format!(
                        r#"<span class="proj-busy-badge node-state ws-state-badge is-standby"><span class="dot idle" aria-hidden="true"></span>后台待命 {}</span>"#,
                        c.waiting_count
                    )
                },
            ),
        ],
        |_| String::new(),
    );
    let ceo_schedule = proj_schedule_badge_html(ceo);
    let pending_badge = project_pending_badge_html(ceo);
    let ceo_ic = render_icon_svg(IconId::AgentCeo, 15, DotSemantic::None);
    format!(
        r#"<div class="sb-ceo-pin"><button type="button" class="sb-ceo-row{active_cls}" data-select-project="global"><span class="{dot_cls}" aria-hidden="true"></span><span class="sb-ceo-ic" aria-hidden="true">{ceo_ic}</span><span class="sb-ceo-meta"><span class="sb-ceo-title">CEO</span><span class="sb-ceo-sub">{esc_preview}</span></span></button>{ceo_schedule}{ceo_state}{pending_badge}</div>"#
    )
}

fn emit_project_node_html(proj: &ProjectSessionsVm) -> String {
    let selected_cls = mux::mux2(proj.is_selected, " selected-proj", "");
    let busy_cls = mux::mux2(
        proj.worker_count > 0 || proj.has_live_execution || proj.pending_count > 0,
        " is-busy",
        mux::mux2(proj.unreviewed_count > 0, " has-unread", ""),
    );
    let expanded_cls = mux::mux2(proj.is_expanded, " expanded", " collapsed");
    let caret = mux::mux2(proj.is_expanded, "▾", "▸");
    let fold_key = format!("space_proj:{}", proj.id);
    let esc_id = escape_html(&proj.id);
    let esc_name = escape_html(&proj.name);
    let proj_schedule = proj_schedule_badge_html(proj);
    let proj_state = project_state_html(proj);
    let pending_badge = project_pending_badge_html(proj);
    let proj_search_btn = {
        let search_ic = render_icon_svg(IconId::ToolSearch, 16, DotSemantic::None);
        format!(
            r#"<button type="button" class="proj-search-btn icon-only-btn" data-ui-act="open-project-search" data-project-id="{esc_id}" aria-label="搜索 {esc_name} 会话" title="搜索 {esc_name} 会话">{search_ic}</button>"#,
        )
    };
    let proj_menu_btn = {
        let more_ic = render_icon_svg(IconId::ActMore, 16, DotSemantic::None);
        format!(
            r#"<button type="button" class="proj-menu-btn icon-only-btn" data-toggle-fold="{}" data-sidebar-project-menu="{esc_id}" aria-expanded="{}" aria-label="项目操作" title="编辑 / 删除项目">{more_ic}</button>"#,
            escape_html(&format!("proj_menu:{}", proj.id)),
            proj.menu_open,
        )
    };
    let proj_folder_icon = render_icon_svg(IconId::ActFolder, 17, DotSemantic::None);
    let mut sessions_html = String::new();
    mux::mux2_lazy(
        proj.is_expanded,
        (),
        |_| {
            let mut filtered: Vec<&SessionRowVm> = proj
                .sessions
                .iter()
                .chain(proj.tech_master_sessions.iter())
                .filter(|r| !r.archived)
                .collect();
            filtered.sort_by(|a, b| {
                session_row_rank(b)
                    .cmp(&session_row_rank(a))
                    .then_with(|| b.updated_at.cmp(&a.updated_at))
            });
            let online: Vec<&SessionRowVm> = filtered.iter().copied().filter(|r| !r.is_history).collect();
            let history: Vec<&SessionRowVm> = filtered.iter().copied().filter(|r| r.is_history).collect();

            sessions_html.push_str(r#"<div class="session-list">"#);
            for row in &online {
                sessions_html.push_str(&session_row_html(row));
            }
            mux::mux2_lazy(
                filtered.is_empty(),
                (),
                |_| {
                    sessions_html.push_str(&format!(
                        r#"<div class="session-empty">{}</div>"#,
                        render_empty_group_notice("暂无会话")
                    ));
                },
                |_| (),
            );
            sessions_html.push_str("</div>");

            mux::mux2_lazy(
                history.is_empty(),
                (),
                |_| (),
                |_| {
                    let visible_len = mux::mux2(
                        proj.history_expanded || history.len() <= HISTORY_COLLAPSED_LIMIT,
                        history.len(),
                        HISTORY_COLLAPSED_LIMIT,
                    );
                    let hidden_count = history.len().saturating_sub(visible_len);
                    sessions_html.push_str(r#"<div class="session-history-group"><div class="session-history-head">历史会话</div><div class="session-list is-history">"#);
                    for row in history.iter().take(visible_len) {
                        sessions_html.push_str(&session_row_html(row));
                    }
                    sessions_html.push_str("</div>");
                    when(history.len() > HISTORY_COLLAPSED_LIMIT, || {
                        let btn_html = mux2_lazy(
                            hidden_count > 0,
                            || {
                                format!(
                                    r#"<button type="button" class="sess-expand-btn" data-ui-act="toggle-project-history" data-project-id="{esc_id}"><span>展开全部历史（还有 {hidden_count} 条）</span><span aria-hidden="true">▾</span></button>"#
                                )
                            },
                            || {
                                format!(
                                    r#"<button type="button" class="sess-expand-btn" data-ui-act="toggle-project-history" data-project-id="{esc_id}"><span>收起历史会话</span><span aria-hidden="true">▴</span></button>"#
                                )
                            },
                        );
                        sessions_html.push_str(&btn_html);
                    });
                    sessions_html.push_str("</div>");
                },
            );
        },
        |_| (),
    );
    format!(
        r#"<div class="proj-node rail-proj-wrap{selected_cls}{busy_cls}{expanded_cls}"><div class="proj-row rail-proj-head"><span class="proj-row-title rail-proj-left"><button type="button" class="caret-btn" data-toggle-fold="{}" aria-expanded="{}" aria-label="展开或收起 {esc_name}">{caret}</button><button type="button" class="proj-row-left rail-proj-left" data-select-project="{esc_id}"><span class="proj-folder-icon" aria-hidden="true">{proj_folder_icon}</span><span class="proj-row-name rail-proj-title">{esc_name}</span></button></span><span class="proj-row-right">{proj_schedule}{proj_state}{pending_badge}{proj_search_btn}{proj_menu_btn}</span></div>{menu}{sessions_html}</div>"#,
        escape_html(&fold_key),
        proj.is_expanded,
        menu = emit_project_menu_html(proj),
    )
}

fn emit_sidebar_footer_html(vm: &SpaceIndexViewModel) -> String {
    let quick_chips = mux::priority_mux(
        [
            (
                vm.is_android_client,
                r#"<button type="button" class="sb-quick-chip" data-open-drawer="mobile_exec">手机执行</button><button type="button" class="sb-quick-chip" data-goto-panel="stats">用量</button><button type="button" class="sb-quick-chip" data-android-cmd="openPermissionSetup">权限</button><button type="button" class="sb-quick-chip" data-android-cmd="openFileBrowser" data-android-tab="workspace">文件</button>"#,
            ),
            (
                vm.is_remote_ui_only,
                r#"<button type="button" class="sb-quick-chip" data-goto-panel="board" data-center-tab="board">看板</button><button type="button" class="sb-quick-chip" data-goto-panel="stats">用量</button><button type="button" class="sb-quick-chip" data-goto-panel="nodes" data-center-tab="nodes">节点</button>"#,
            ),
        ],
        r#"<button type="button" class="sb-quick-chip" data-open-drawer="mobile_exec">手机执行</button><button type="button" class="sb-quick-chip" data-goto-panel="board" data-center-tab="board">看板</button><button type="button" class="sb-quick-chip" data-goto-panel="stats">用量</button><button type="button" class="sb-quick-chip" data-goto-panel="nodes" data-center-tab="nodes">节点</button>"#,
    );
    let gear_ic = render_icon_svg(IconId::SysGear, 15, DotSemantic::None);
    format!(
        r#"<div class="sb-foot"><div class="sb-quick-grid">{quick_chips}</div><div class="sb-account-row"><button type="button" class="sb-node-info" data-route="nav.settings.client" title="账号与连接"><span class="dot live" aria-hidden="true"></span><span class="sb-node-text"><span class="sb-node-name">{}</span><span class="sb-node-sub tabular">在线 {} 台</span></span></button><button type="button" class="subtle-btn icon-only-btn" data-route="nav.settings.client" title="系统设置" aria-label="系统设置">{gear_ic}</button></div></div>"#,
        escape_html(&vm.account_pill_label),
        vm.online_hosts_count,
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
    let search_ic = render_icon_svg(IconId::ToolSearch, 14, DotSemantic::None);
    let plus_ic = render_icon_svg(IconId::ActPlus, 15, DotSemantic::None);
    let total_sessions: usize = vm
        .projects
        .iter()
        .map(|p| {
            p.sessions.iter().filter(|s| !s.archived).count()
                + p.tech_master_sessions.iter().filter(|s| !s.archived).count()
        })
        .sum::<usize>()
        + vm.ceo
            .as_ref()
            .map(|c| c.sessions.iter().filter(|s| !s.archived).count())
            .unwrap_or(0);
    let mut out = String::with_capacity(6400);
    out.push_str(r#"<aside class="ha-space-index space-rail ha-sessions-sidebar" aria-label="Sessions"><div class="sb-top"><div class="brand"><span class="brand-mark">H</span><span>HumanAgent</span></div>"#);
    let brake_short = mux::mux2(vm.global_paused, "已暂停", "暂停");
    let power_cls = mux::mux2(
        vm.low_power_mode,
        "power-mode-btn compact is-low-power",
        "power-mode-btn compact",
    );
    let power_label = mux::mux2(vm.low_power_mode, "低功耗", "正常");
    let power_title = mux::mux2(
        vm.low_power_mode,
        "低功耗节流已开启（并发受限）· 点击切回正常全速模式",
        "当前为正常全速模式 · 点击开启低功耗节流",
    );
    let power_pressed = mux::mux2(vm.low_power_mode, "true", "false");
    out.push_str(&format!(
        r#"<div class="sb-top-actions"><button type="button" id="btn-low-power-toggle" class="{power_cls}" data-remote-flag="low_power" title="{power_title}" aria-label="{power_title}" aria-pressed="{power_pressed}"><span class="power-mode-dot" aria-hidden="true"></span><span class="power-mode-label">{power_label}</span></button><button type="button" id="btn-pause-all" class="{brake_cls}" data-ui-act="toggle-global-pause" title="{brake_title}" aria-label="{brake_title}">{brake_ic}<span class="brake-all-label">{brake_short}</span></button></div></div>"#
    ));
    out.push_str(&format!(
        r#"<div class="sb-search-wrap"><button type="button" id="btn-sidebar-search" class="sb-search-btn" data-ui-act="open-global-search" aria-label="搜索项目或历史会话">{search_ic}<span class="lbl">搜索项目或历史会话…</span><span class="kbd-hint">⌘K</span></button></div>"#
    ));
    out.push_str(r#"<div class="sb-scroll">"#);
    on_some(vm.ceo.as_ref(), |ceo| {
        out.push_str(&emit_ceo_pin_html(ceo));
    });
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
    out.push_str("</div></div>");
    out.push_str(&emit_sidebar_footer_html(&vm));
    out.push_str("</aside>");
    Ok(out)
}

fn highlight_query_html(text: &str, query: &str) -> String {
    let q = query.trim();
    let Some(()) = (!q.is_empty()).then_some(()) else {
        return escape_html(text);
    };
    let q_chars: Vec<char> = q.chars().flat_map(|c| c.to_lowercase()).collect();
    let Some(()) = (!q_chars.is_empty()).then_some(()) else {
        return escape_html(text);
    };
    let mut out = String::with_capacity(text.len() + 16);
    let src_chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut lower_chars: Vec<char> = Vec::with_capacity(src_chars.len());
    let mut lower_to_src: Vec<usize> = Vec::with_capacity(src_chars.len());
    for (idx, (_, ch)) in src_chars.iter().enumerate() {
        for lc in ch.to_lowercase() {
            lower_chars.push(lc);
            lower_to_src.push(idx);
        }
    }
    let mut pos = 0usize;
    let mut emitted_src = 0usize;
    while pos + q_chars.len() <= lower_chars.len() {
        let matched = lower_chars[pos..pos + q_chars.len()] == q_chars[..];
        let mut advance = 1usize;
        when(matched, || {
            let start_src = lower_to_src[pos];
            let end_lower = pos + q_chars.len() - 1;
            let end_src = lower_to_src[end_lower] + 1;
            when(start_src >= emitted_src && end_src > start_src, || {
                let prefix_byte = src_chars[emitted_src].0;
                let match_start_byte = src_chars[start_src].0;
                let match_end_byte = src_chars.get(end_src).map(|p| p.0).unwrap_or(text.len());
                out.push_str(&escape_html(&text[prefix_byte..match_start_byte]));
                out.push_str("<mark>");
                out.push_str(&escape_html(&text[match_start_byte..match_end_byte]));
                out.push_str("</mark>");
                emitted_src = end_src;
                advance = q_chars.len();
            });
        });
        pos += advance;
    }
    when(emitted_src < src_chars.len(), || {
        let tail_byte = src_chars[emitted_src].0;
        out.push_str(&escape_html(&text[tail_byte..]));
    });
    out
}

fn collect_local_search_hits(store: &UiV2AppStore) -> Vec<SessionSearchHit> {
    let q = store.global_search_query.trim().to_lowercase();
    let scope_current = store.global_search_scope == "current";
    let active_pid = store.effective_global_search_project_id().unwrap_or("");
    let kind = store.global_search_kind.as_str();
    let mut agent_keys: Vec<(String, String)> = Vec::new();
    let ceo_key = mux::mux2_owned(
        store.ceo_agent_key.trim().is_empty(),
        "global:ceo".to_string(),
        store.ceo_agent_key.clone(),
    );
    when(
        !scope_current || active_pid.is_empty() || active_pid == "global",
        || {
            agent_keys.push(("global".to_string(), ceo_key));
        },
    );
    for proj in store
        .projects
        .iter()
        .filter(|proj| !scope_current || proj.id == active_pid)
    {
        agent_keys.push((proj.id.clone(), project_explicit_agent_key(&proj.id)));
        when(proj.is_self_source, || {
            agent_keys.push((proj.id.clone(), format!("{}:tech_master", proj.id)));
        });
    }
    let mut hits = Vec::new();
    for (pid, ak) in agent_keys {
        let sessions = store
            .sessions_by_agent
            .get(&ak)
            .filter(|v| !v.is_empty())
            .cloned()
            .unwrap_or_else(|| store.sessions_for_agent(&ak));
        for s in sessions {
            let is_active_state = !s.archived && s.has_live_task;
            let state_ok = mux::priority_mux(
                [
                    (kind == "active", is_active_state),
                    (kind == "history", !is_active_state),
                ],
                true,
            );
            let is_tech_master = ak.ends_with(":tech_master");
            let matched = q.is_empty()
                || s.title.to_lowercase().contains(&q)
                || s.last_message_preview.to_lowercase().contains(&q)
                || pid.to_lowercase().contains(&q)
                || s.session_id.to_lowercase().contains(&q)
                || (is_tech_master
                    && ("techmaster".contains(&q)
                        || "升级官".contains(&q)
                        || "技术大师".contains(&q)));
            when(state_ok && matched, || {
                hits.push(SessionSearchHit {
                    session_id: s.session_id,
                    agent_key: ak.clone(),
                    project_id: pid.clone(),
                    title: mux::mux2_owned(
                        s.title.trim().is_empty(),
                        "主会话".to_string(),
                        s.title,
                    ),
                    archived: s.archived,
                    has_live_task: s.has_live_task,
                    updated_at: s.updated_at,
                    preview: s.last_message_preview.clone(),
                    snippet: s.last_message_preview,
                    matched_in_body: false,
                });
            });
        }
    }
    hits.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    hits.truncate(80);
    hits
}

fn render_search_hit_html(hit: &SessionSearchHit, query: &str) -> String {
    let esc_ak = escape_html(&hit.agent_key);
    let esc_sid = escape_html(&hit.session_id);
    let esc_pid = escape_html(&hit.project_id);
    let pid_html = highlight_query_html(&hit.project_id, query);
    let esc_updated = escape_html(&hit.updated_at);
    let title_html = highlight_query_html(
        mux::mux2(hit.title.trim().is_empty(), "主会话", hit.title.as_str()),
        query,
    );
    let snippet_src = mux::mux2(
        hit.snippet.trim().is_empty(),
        hit.preview.as_str(),
        hit.snippet.as_str(),
    );
    let snippet_html = mux::mux2_lazy(
        snippet_src.trim().is_empty(),
        (),
        |_| String::from("无预览摘要"),
        |_| highlight_query_html(snippet_src, query),
    );
    let dot_cls = mux::mux2(
        hit.has_live_task && !hit.archived,
        "dot live",
        mux::mux2(hit.archived, "dot idle", "dot"),
    );
    let body_badge = mux::mux2_lazy(
        hit.matched_in_body,
        (),
        |_| String::from(r#"<span class="search-hit-badge">正文命中</span>"#),
        |_| String::new(),
    );
    let archived_cls = mux::mux2(hit.archived, " is-archived", "");
    let state_badge = mux::mux2(
        hit.archived,
        r#"<span class="search-hit-badge is-archived">已归档</span>"#,
        mux::mux2(
            hit.has_live_task,
            r#"<span class="search-hit-badge is-live">进行中</span>"#,
            "",
        ),
    );
    let restore_btn = mux::mux2_lazy(
        hit.archived,
        (),
        |_| {
            format!(
                r#"<button type="button" class="search-hit-restore-btn" data-restore-chat-session="{esc_sid}" data-chat-agent-key="{esc_ak}" aria-label="恢复归档会话">恢复</button>"#
            )
        },
        |_| String::new(),
    );
    format!(
        r#"<div class="search-hit-item{archived_cls}"><button type="button" class="search-hit" data-search-hit-agent="{esc_ak}" data-search-hit-session="{esc_sid}" data-search-hit-project="{esc_pid}"><span class="search-hit-top"><span class="search-hit-title"><span class="{dot_cls}" aria-hidden="true"></span><span>{title_html}</span>{state_badge}{body_badge}</span><span class="search-hit-proj">{pid_html}</span></span><span class="search-hit-snippet">{snippet_html}</span><span class="search-hit-meta tabular">{esc_updated}</span></button>{restore_btn}</div>"#
    )
}

/// Global session search modal (`⌘K` / sidebar search button).
/// Mounted at shell root so it remains accessible even when the mobile sidebar is closed.
pub fn render_global_search_modal(store: &UiV2AppStore) -> String {
    let Some(()) = store.global_search_open.then_some(()) else {
        return String::new();
    };
    let query = &store.global_search_query;
    let esc_query = escape_html(query);
    let search_ic = render_icon_svg(IconId::ToolSearch, 15, DotSemantic::None);
    let close_ic = render_icon_svg(IconId::ActClose, 15, DotSemantic::None);
    let scope_all_cls = mux::mux2(store.global_search_scope != "current", "filter-chip is-active", "filter-chip");
    let scope_cur_cls = mux::mux2(store.global_search_scope == "current", "filter-chip is-active", "filter-chip");
    let scope_cur_label = mux2_lazy(
        store.global_search_scope == "current",
        || {
            store
                .effective_global_search_project_id()
                .map(|pid| {
                    let pname = store.project_display_name(Some(pid), None);
                    format!("仅 {}", escape_html(&pname))
                })
                .unwrap_or_else(|| "仅当前项目".to_string())
        },
        || "仅当前项目".to_string(),
    );
    let kind_all_cls = mux::mux2(
        store.global_search_kind != "active" && store.global_search_kind != "history",
        "filter-chip is-active",
        "filter-chip",
    );
    let kind_act_cls = mux::mux2(store.global_search_kind == "active", "filter-chip is-active", "filter-chip");
    let kind_hist_cls = mux::mux2(store.global_search_kind == "history", "filter-chip is-active", "filter-chip");
    let body_cls = mux::mux2(store.global_search_include_body, "filter-chip is-active", "filter-chip");

    let hits: Vec<SessionSearchHit> = mux2_lazy(
        store.live_sync_enabled,
        || store.global_search_hits.clone(),
        || collect_local_search_hits(store),
    );
    let results_html = mux2_lazy(
        store.live_sync_enabled && store.global_search_loading && hits.is_empty(),
        || String::from(r#"<div class="search-empty">正在检索全部历史会话…</div>"#),
        || {
            mux2_lazy(
                hits.is_empty(),
                || String::from(r#"<div class="search-empty">未找到匹配会话</div>"#),
                || {
                    let mut buf = String::with_capacity(hits.len() * 240);
                    for hit in &hits {
                        buf.push_str(&render_search_hit_html(hit, query));
                    }
                    buf
                },
            )
        },
    );
    let loading_hint = mux::mux2(
        store.live_sync_enabled && store.global_search_loading,
        r#"<span class="search-loading-tag">检索中…</span>"#,
        "",
    );

    format!(
        r#"<div id="ha-global-search-modal" class="modal-mask is-open" role="dialog" aria-modal="true" aria-label="全局会话搜索"><div class="modal-card"><div class="search-input-row"><span class="search-input-ic" aria-hidden="true">{search_ic}</span><input id="ha-global-search-input" type="text" value="{esc_query}" placeholder="搜索项目名、会话标题或消息正文…" autocomplete="off" />{loading_hint}<button type="button" class="subtle-btn icon-only-btn" data-ui-act="close-global-search" title="关闭搜索" aria-label="关闭搜索">{close_ic}</button></div><div class="search-filters"><button type="button" class="{scope_all_cls}" data-search-scope="all">全部项目</button><button type="button" class="{scope_cur_cls}" data-search-scope="current">{scope_cur_label}</button><span class="search-filter-sep" aria-hidden="true"></span><button type="button" class="{kind_all_cls}" data-search-kind="all">全部状态</button><button type="button" class="{kind_act_cls}" data-search-kind="active">进行中</button><button type="button" class="{kind_hist_cls}" data-search-kind="history">历史/归档</button><span class="search-filter-sep" aria-hidden="true"></span><button type="button" class="{body_cls}" data-ui-act="toggle-search-body">含消息正文</button></div><div class="search-results">{results_html}</div></div></div>"#
    )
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

pub const CHIP_CHAIN_UI_V2_SPACE_INDEX_CIRCUIT: ChipChainSpec<2> = ChipChainSpec::new(
    "UiV2SpaceIndexCircuit",
    "ui_v2_store_ref",
    "space_index_html",
    [
        ChipStepSpec::new("ui_l0_view_guard", "ui_v2_store_ref", "space_index_vm", Effect::Pure),
        ChipStepSpec::new("ui_l0_dom_projection", "space_index_vm", "space_index_html", Effect::Pure),
    ],
);

pub fn ui_v2_space_index_circuit<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, SpaceIndexCircuitReq<'a>, String> {
    Chain2::new(
        &CHIP_CHAIN_UI_V2_SPACE_INDEX_CIRCUIT,
        ui_l0_view_guard,
        ui_l0_dom_projection,
    )
}

pub fn render_space_index_chip(store: &UiV2AppStore) -> Result<String, String> {
    ui_v2_space_index_circuit().run(&UI_V2_CHIP_POLICY_TABLE, SpaceIndexCircuitReq(store))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::TaskSnapshot;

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
        assert!(html.contains(r#"id="btn-sidebar-search""#));
        assert!(!html.contains(r#"id="btn-sidebar-new""#));
        assert!(html.contains(r#"id="btn-pause-all""#));
        assert!(html.contains(r#"class="sb-ceo-pin""#));
        assert!(html.contains(r#"class="sb-foot""#));
        assert!(html.contains(r#"class="sb-quick-grid""#));
        assert!(html.contains(r#"data-select-project="humanagent""#));
        assert!(html.contains(r#"data-toggle-fold="space_proj:humanagent""#));
        assert!(
            !html.contains("proj-local-search") && !html.contains("data-project-local-search"),
            "sidebar project groups must not render inline local search inputs"
        );
        assert!(
            html.contains(r#"class="proj-search-btn icon-only-btn""#),
            "project row must provide compact icon-only search button"
        );
        assert!(html.contains(r#"data-ui-act="open-project-search""#));
        assert!(html.contains(r#"data-project-id="humanagent""#));
        assert!(html.contains("worker"), "session rows must expose worker counts");
        assert!(html.contains("交互"), "session rows must identify the interactive session");
        assert!(html.contains(r#"data-select-chat-session="#));
        assert!(html.contains(r#"data-ui-act="toggle-global-pause""#));
        assert!(!html.contains(r#"class="proj-new-session-btn""#), "project row must not expose direct new-session button");
        assert!(!html.contains(r#"data-create-chat-session="humanagent:explicit""#));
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

    #[test]
    fn history_sessions_cap_at_five_and_expand_on_toggle_or_filter() {
        let mut store = UiV2AppStore::new(392);
        store
            .apply_action(crate::store::UiV2Action::SelectProject {
                project_id: "humanagent".into(),
            })
            .unwrap();
        let ak = "humanagent:explicit".to_string();
        let mut list = store.sessions_by_agent.get(&ak).cloned().unwrap_or_default();
        for i in 0..7 {
            list.push(ChatSessionSummary {
                session_id: format!("hist-{i}"),
                title: format!("历史记录 {i}"),
                is_main: false,
                is_sub_session: false,
                has_live_task: false,
                accepts_external_ingress: false,
                last_message_preview: format!("预览 {i}"),
                updated_at: format!("2026-12-0{i}T00:00:00Z"),
                archived: false,
            });
        }
        store.sessions_by_agent.insert(ak, list);

        let collapsed = render_space_index_chip(&store).unwrap();
        assert!(collapsed.contains("展开全部历史（还有"));
        assert!(collapsed.contains(r#"data-ui-act="toggle-project-history""#));

        store
            .apply_action(crate::store::UiV2Action::ToggleProjectHistoryExpand {
                project_id: "humanagent".into(),
            })
            .unwrap();
        let expanded = render_space_index_chip(&store).unwrap();
        assert!(expanded.contains("收起历史会话"));
        assert!(expanded.contains("hist-0"));
    }

    #[test]
    fn global_search_modal_filters_and_highlights_offline() {
        let mut store = UiV2AppStore::new(392);
        assert!(render_global_search_modal(&store).is_empty());
        store.live_sync_enabled = false;
        store.sessions_by_agent.insert(
            "humanagent:explicit".into(),
            vec![ChatSessionSummary {
                session_id: "s-search-1".into(),
                title: "HumanAgent 自适应布局讨论".into(),
                is_main: true,
                is_sub_session: false,
                has_live_task: true,
                accepts_external_ingress: true,
                last_message_preview: "验证 Cmd+K 与 4 档断点".into(),
                updated_at: "2026-12-26T00:00:00Z".into(),
                archived: false,
            }],
        );
        store
            .apply_action(crate::store::UiV2Action::OpenGlobalSearch {
                scope: Some("all".into()),
                project_id: None,
            })
            .unwrap();
        store
            .apply_action(crate::store::UiV2Action::SetGlobalSearchQuery {
                query: "自适应".into(),
            })
            .unwrap();
        let modal = render_global_search_modal(&store);
        assert!(modal.contains(r#"id="ha-global-search-modal""#));
        assert!(modal.contains(r#"id="ha-global-search-input""#));
        assert!(modal.contains(r#"data-search-hit-session="s-search-1""#));
        assert!(modal.contains("<mark>自适应</mark>"));
    }

    #[test]
    fn project_search_icon_scopes_modal_and_live_query_without_switching_active_project() {
        let mut store = UiV2AppStore::new(1280);
        store.live_sync_enabled = false;
        store.projects = vec![
            crate::store::WorkspaceProjectEntry {
                id: "proj-a".into(),
                name: "Alpha".into(),
                raw_name: "Alpha".into(),
                workspace_id: "ws-a".into(),
                workspace_group: "Alpha".into(),
                host_id: "local".into(),
                cwd: "/tmp/a".into(),
                pinned: false,
                paused: false,
                high_concurrency: false,
                max_concurrency: 4,
                berserk_mode: false,
                auto_dispatch_bugs_enabled: false,
                auto_dispatch_idle_threshold: 0,
                auto_dispatch_cooldown_secs: 0,
                running_count: 0,
                alert_count: 0,
                explicit_agent_key: "proj-a:explicit".into(),
                is_self_source: false,
                agents: Vec::new(),
            },
            crate::store::WorkspaceProjectEntry {
                id: "proj-b".into(),
                name: "Beta".into(),
                raw_name: "Beta".into(),
                workspace_id: "ws-b".into(),
                workspace_group: "Beta".into(),
                host_id: "local".into(),
                cwd: "/tmp/b".into(),
                pinned: false,
                paused: false,
                high_concurrency: false,
                max_concurrency: 4,
                berserk_mode: false,
                auto_dispatch_bugs_enabled: false,
                auto_dispatch_idle_threshold: 0,
                auto_dispatch_cooldown_secs: 0,
                running_count: 0,
                alert_count: 0,
                explicit_agent_key: "proj-b:explicit".into(),
                is_self_source: false,
                agents: Vec::new(),
            },
        ];
        store.active_project_id = "proj-a".into();
        store.active_agent_key = "proj-a:explicit".into();
        store.sessions_by_agent.insert(
            "proj-a:explicit".into(),
            vec![ChatSessionSummary {
                session_id: "sess-a".into(),
                title: "共同关键词会话A".into(),
                is_main: true,
                is_sub_session: false,
                has_live_task: false,
                accepts_external_ingress: true,
                last_message_preview: "".into(),
                updated_at: "2026-12-27T01:00:00Z".into(),
                archived: false,
            }],
        );
        store.sessions_by_agent.insert(
            "proj-b:explicit".into(),
            vec![ChatSessionSummary {
                session_id: "sess-b".into(),
                title: "共同关键词会话B".into(),
                is_main: true,
                is_sub_session: false,
                has_live_task: false,
                accepts_external_ingress: true,
                last_message_preview: "".into(),
                updated_at: "2026-12-27T02:00:00Z".into(),
                archived: false,
            }],
        );

        store
            .apply_action(crate::store::UiV2Action::OpenGlobalSearch {
                scope: Some("current".into()),
                project_id: Some("proj-b".into()),
            })
            .unwrap();
        assert_eq!(store.active_project_id, "proj-a");
        assert_eq!(store.effective_global_search_project_id(), Some("proj-b"));
        store
            .apply_action(crate::store::UiV2Action::SetGlobalSearchQuery {
                query: "共同关键词".into(),
            })
            .unwrap();
        let modal = render_global_search_modal(&store);
        assert!(modal.contains("仅 Beta"), "scope chip must name target project: {modal}");
        assert!(modal.contains(r#"data-search-hit-session="sess-b""#), "{modal}");
        assert!(!modal.contains(r#"data-search-hit-session="sess-a""#), "{modal}");

        // Ticket sub-session task must never leak into active main session lane.
        let tkt_task: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-tkt-1",
            "title": "FlClash Ticket",
            "directive": "Handle cross-project ticket",
            "projectId": "proj-a",
            "agentKey": "proj-a:explicit",
            "currentOwner": "proj-a:explicit",
            "sessionId": "tkt-proj-48522357-0001",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-28T05:25:00Z",
            "updatedAt": "2026-12-28T05:26:00Z"
        }))
        .unwrap();
        store.active_session_id = "main".into();
        assert!(
            !store.task_belongs_to_active_session_lane(&tkt_task),
            "cross-project ticket sub-session task must not appear in main session lane"
        );
    }

    #[test]
    fn android_footer_shows_native_quick_chips() {
        let mut store = UiV2AppStore::new(392);
        store.bootstrap.platform = crate::ops::ClientPlatform::Android;
        let html = render_space_index_chip(&store).unwrap();
        assert!(html.contains(r#"data-android-cmd="openPermissionSetup""#));
        assert!(html.contains(r#"data-android-cmd="openFileBrowser""#));
        assert!(html.contains(r#"data-open-drawer="mobile_exec""#));
    }

    #[test]
    fn new_session_running_state_does_not_leak_into_old_main_session() {
        let mut store = UiV2AppStore::new(1360);
        store.live_sync_enabled = false;
        store.scene = PrimaryScene::ProjectExplicitSession;
        store.active_project_id = "iso-proj".into();
        store.active_agent_key = "iso-proj:explicit".into();
        store.active_session_id = "main".into();
        store.projects.push(crate::store::WorkspaceProjectEntry {
            id: "iso-proj".into(),
            name: "IsoProj".into(),
            raw_name: "iso-proj".into(),
            workspace_id: "default".into(),
            workspace_group: "default".into(),
            host_id: "local".into(),
            cwd: "/Volumes/extension/code/iso-proj".into(),
            pinned: false,
            paused: false,
            high_concurrency: false,
            max_concurrency: 4,
            berserk_mode: false,
            auto_dispatch_bugs_enabled: false,
            auto_dispatch_idle_threshold: 0,
            auto_dispatch_cooldown_secs: 0,
            running_count: 1,
            alert_count: 0,
            explicit_agent_key: "iso-proj:explicit".into(),
            is_self_source: false,
            agents: Vec::new(),
        });
        store.sessions_by_agent.insert(
            "iso-proj:explicit".into(),
            vec![
                ChatSessionSummary {
                    session_id: "main".into(),
                    title: "主会话".into(),
                    is_main: true,
                    is_sub_session: false,
                    has_live_task: false,
                    accepts_external_ingress: false,
                    last_message_preview: "old".into(),
                    updated_at: "2026-12-26T00:00:00Z".into(),
                    archived: false,
                },
                ChatSessionSummary {
                    session_id: "sess-new".into(),
                    title: "新会话".into(),
                    is_main: false,
                    is_sub_session: true,
                    has_live_task: true,
                    accepts_external_ingress: true,
                    last_message_preview: "new".into(),
                    updated_at: "2026-12-26T01:00:00Z".into(),
                    archived: false,
                },
            ],
        );

        let old_done: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-old-done",
            "title": "Old done task",
            "directive": "Old",
            "projectId": "iso-proj",
            "agentKey": "iso-proj:explicit",
            "sessionId": "main",
            "ownerEpoch": 1,
            "status": "succeeded",
            "createdAt": "2026-12-26T00:00:00Z",
            "updatedAt": "2026-12-26T00:01:00Z"
        }))
        .unwrap();
        let new_live: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-new-live",
            "title": "New live task",
            "directive": "New",
            "projectId": "iso-proj",
            "agentKey": "iso-proj:explicit",
            "sessionId": "sess-new",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-26T01:00:00Z",
            "updatedAt": "2026-12-26T01:01:00Z"
        }))
        .unwrap();
        let new_worker_direct: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-worker-direct",
            "title": "Direct worker",
            "directive": "Work",
            "projectId": "iso-proj",
            "agentKey": "iso-proj:worker-1",
            "parentTaskId": "task-new-live",
            "subagentRole": "worker",
            "sessionId": "sess-new",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-26T01:01:00Z",
            "updatedAt": "2026-12-26T01:02:00Z"
        }))
        .unwrap();
        let new_worker_inherited: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-worker-inherited",
            "title": "Inherited worker",
            "directive": "Work",
            "projectId": "iso-proj",
            "agentKey": "iso-proj:worker-2",
            "parentTaskId": "task-new-live",
            "subagentRole": "worker",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-26T01:01:00Z",
            "updatedAt": "2026-12-26T01:02:00Z"
        }))
        .unwrap();
        store.sse_store.upsert_task_snapshot(None, old_done);
        store.sse_store.upsert_task_snapshot(None, new_live);
        store.sse_store.upsert_task_snapshot(None, new_worker_direct);
        store.sse_store.upsert_task_snapshot(None, new_worker_inherited);

        store.active_intakes.push(crate::store::ActiveIntakeEntry {
            request_id: "req-new".into(),
            agent_key: "iso-proj:explicit".into(),
            session_id: "sess-new".into(),
            project_id: Some("iso-proj".into()),
            stage: "routing".into(),
            attempt: 1,
            task_id: None,
            preview_text: "hello".into(),
            started_at: "now".into(),
            error: None,
        });
        store.pending_submission = Some(crate::store::PendingSubmissionEntry {
            agent_key: "iso-proj:explicit".into(),
            session_id: "sess-new".into(),
            text: "hello".into(),
            started_at_hint: "now".into(),
        });

        let space_vm = project_space_index_vm(&store).unwrap();
        let proj_vm = space_vm.projects.iter().find(|p| p.id == "iso-proj").unwrap();
        assert_eq!(proj_vm.worker_count, 3);
        let main_row = proj_vm.sessions.iter().find(|s| s.session_id == "main").unwrap();
        let new_row = proj_vm.sessions.iter().find(|s| s.session_id == "sess-new").unwrap();
        assert_eq!(main_row.dot_cls, "idle");
        assert_eq!(main_row.worker_count, 0);
        assert_eq!(new_row.dot_cls, "live");
        assert_eq!(new_row.worker_count, 3);

        // Old `main` session must look completely idle in stream and composer.
        let main_stream = crate::chips::borderless_stream_chip::render_borderless_stream_chip(&store).unwrap();
        assert!(!main_stream.contains("New live task"));
        assert!(!main_stream.contains("data-bop=\"runtime:iso-proj:explicit:stop_agent\""));
        assert!(store.active_intakes.iter().all(|i| !store.intake_belongs_to_active_session(i)));
        assert!(store.pending_submission_for_active_session().is_none());
        let main_composer = crate::chips::composer_inject_chip::render_composer_dock_chip(&store).unwrap();
        assert!(!main_composer.contains("id=\"ha-composer-stop\""));

        // New `sess-new` session must show live task, intake, pending submission, and Stop button.
        store.active_session_id = "sess-new".into();
        let new_stream = crate::chips::borderless_stream_chip::render_borderless_stream_chip(&store).unwrap();
        assert!(new_stream.contains("New live task"));
        assert!(new_stream.contains("data-bop=\"runtime:iso-proj:explicit:stop_agent\""));
        assert_eq!(store.active_intakes.iter().filter(|i| store.intake_belongs_to_active_session(i)).count(), 1);
        assert!(store.pending_submission_for_active_session().is_some());
        let new_composer = crate::chips::composer_inject_chip::render_composer_dock_chip(&store).unwrap();
        assert!(new_composer.contains("id=\"ha-composer-stop\""));
    }

    #[test]
    fn unselected_busy_projects_default_expand_collapse_on_first_click_and_show_running_badge() {
        let mut store = UiV2AppStore::new(1440);
        crate::live_sync::clear_demo_seeds_for_live_mode(&mut store);
        store.scene = PrimaryScene::CeoOriginHome;
        store.active_project_id = "global".into();
        store.active_agent_key = "global:ceo".into();
        let mk_proj = |id: &str, name: &str| crate::store::WorkspaceProjectEntry {
            id: id.into(),
            name: name.into(),
            raw_name: name.into(),
            workspace_id: "ws-1".into(),
            workspace_group: "WS".into(),
            host_id: "local".into(),
            cwd: format!("/Volumes/extension/tmp/humanagent/{id}"),
            pinned: false,
            paused: false,
            high_concurrency: false,
            max_concurrency: 1,
            berserk_mode: false,
            auto_dispatch_bugs_enabled: false,
            auto_dispatch_idle_threshold: 0,
            auto_dispatch_cooldown_secs: 0,
            running_count: 0,
            alert_count: 0,
            explicit_agent_key: format!("{id}:explicit"),
            is_self_source: false,
            agents: Vec::new(),
        };
        store.projects = vec![
            mk_proj("p-explicit", "ExplicitProj"),
            mk_proj("p-intake", "IntakeProj"),
            mk_proj("p-sesslive", "SessLiveProj"),
            mk_proj("p-idle", "IdleProj"),
        ];

        let explicit_live: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-exp-1",
            "title": "Explicit running task",
            "directive": "Do work",
            "projectId": "p-explicit",
            "agentKey": "p-explicit:explicit",
            "sessionId": "main",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-26T02:00:00Z",
            "updatedAt": "2026-12-26T02:01:00Z"
        }))
        .unwrap();
        store.sse_store.upsert_task_snapshot(None, explicit_live);
        store.active_intakes.push(crate::store::ActiveIntakeEntry {
            request_id: "req-intake".into(),
            agent_key: "p-intake:explicit".into(),
            session_id: "main".into(),
            project_id: Some("p-intake".into()),
            stage: "routing".into(),
            attempt: 1,
            task_id: None,
            preview_text: "incoming".into(),
            started_at: "now".into(),
            error: None,
        });
        store.sessions_by_agent.insert(
            "p-sesslive:explicit".into(),
            vec![ChatSessionSummary {
                session_id: "main".into(),
                title: "主会话".into(),
                is_main: true,
                is_sub_session: false,
                has_live_task: true,
                accepts_external_ingress: true,
                last_message_preview: "busy".into(),
                updated_at: "2026-12-26T02:02:00Z".into(),
                archived: false,
            }],
        );

        let vm = project_space_index_vm(&store).unwrap();
        let p_exp = vm.projects.iter().find(|p| p.id == "p-explicit").unwrap();
        let p_int = vm.projects.iter().find(|p| p.id == "p-intake").unwrap();
        let p_ses = vm.projects.iter().find(|p| p.id == "p-sesslive").unwrap();
        let p_idl = vm.projects.iter().find(|p| p.id == "p-idle").unwrap();

        assert_eq!(p_exp.worker_count, 1);
        assert_eq!(p_exp.unlisted_worker_count, 0);
        assert!(p_exp.has_live_execution && p_exp.is_expanded);
        assert!(p_int.has_live_execution && p_int.is_expanded);
        assert!(p_ses.has_live_execution && p_ses.is_expanded);
        assert!(!p_idl.has_live_execution && !p_idl.is_expanded);

        let html_exp = emit_project_node_html(p_exp);
        let html_int = emit_project_node_html(p_int);
        let html_ses = emit_project_node_html(p_ses);
        let html_idl = emit_project_node_html(p_idl);
        assert!(
            html_exp.contains("is-busy") && html_exp.contains(" expanded") && html_exp.contains("1 worker") && !html_exp.contains("1 workers"),
            "expanded project must show worker count once on session row (not duplicated on project header): {html_exp}"
        );
        assert!(html_int.contains("is-busy") && html_int.contains(" expanded") && html_int.contains("运行中"));
        assert!(html_ses.contains("is-busy") && html_ses.contains(" expanded") && html_ses.contains("运行中"));
        assert!(!html_idl.contains("运行中") && !html_idl.contains("workers") && html_idl.contains(" collapsed"));

        // First click on toggle_fold collapses the busy project while keeping its running badge visible.
        store
            .apply_action(crate::store::UiV2Action::ToggleFold {
                fold_key: "space_proj:p-explicit".into(),
            })
            .unwrap();
        let vm_after = project_space_index_vm(&store).unwrap();
        let p_exp_after = vm_after.projects.iter().find(|p| p.id == "p-explicit").unwrap();
        assert!(!p_exp_after.is_expanded);
        let html_exp_collapsed = emit_project_node_html(p_exp_after);
        assert!(html_exp_collapsed.contains("1 workers"), "collapsed project must surface its worker count: {html_exp_collapsed}");
        let html_after = emit_project_node_html(p_exp_after);
        assert!(html_after.contains(" collapsed") && html_after.contains("is-busy") && html_after.contains("1 workers"));
    }

    #[test]
    fn unreviewed_completion_turns_green_dot_blue_expands_folder_and_clears_on_open() {
        let now_ms = UiV2AppStore::parse_timestamp_ms("2026-12-26T12:00:00Z").unwrap();
        let make_proj = |id: &str| crate::store::WorkspaceProjectEntry {
            id: id.into(),
            name: id.into(),
            raw_name: id.into(),
            workspace_id: "ws".into(),
            workspace_group: "ws".into(),
            host_id: "local".into(),
            cwd: "/tmp".into(),
            pinned: false,
            paused: false,
            high_concurrency: false,
            max_concurrency: 1,
            berserk_mode: false,
            auto_dispatch_bugs_enabled: false,
            auto_dispatch_idle_threshold: 0,
            auto_dispatch_cooldown_secs: 0,
            running_count: 0,
            alert_count: 0,
            explicit_agent_key: format!("{id}:explicit"),
            is_self_source: false,
            agents: vec![],
        };

        let mut store = UiV2AppStore::new(1280);
        store.boot_now_ms = now_ms;
        store.projects = vec![make_proj("p-idle"), make_proj("p-recent"), make_proj("p-old")];
        store.active_project_id = "p-idle".into();
        store.active_agent_key = "p-idle:explicit".into();
        store.active_session_id = "main".into();
        store.scene = PrimaryScene::ProjectExplicitSession;

        store.sessions_by_agent.insert(
            "p-recent:explicit".into(),
            vec![
                ChatSessionSummary {
                    session_id: "main".into(),
                    title: "主会话".into(),
                    is_main: true,
                    is_sub_session: false,
                    has_live_task: false,
                    accepts_external_ingress: false,
                    last_message_preview: String::new(),
                    updated_at: "2026-12-25T00:00:00Z".into(),
                    archived: false,
                },
                ChatSessionSummary {
                    session_id: "sub-1".into(),
                    title: "刚刚完成的任务".into(),
                    is_main: false,
                    is_sub_session: true,
                    has_live_task: true,
                    accepts_external_ingress: true,
                    last_message_preview: "已完成报告".into(),
                    updated_at: "2026-12-26T11:00:00Z".into(),
                    archived: false,
                },
            ],
        );
        store.sessions_by_agent.insert(
            "p-old:explicit".into(),
            vec![ChatSessionSummary {
                session_id: "main".into(),
                title: "很久之前".into(),
                is_main: true,
                is_sub_session: false,
                has_live_task: false,
                accepts_external_ingress: true,
                last_message_preview: "旧结果".into(),
                updated_at: "2026-12-24T10:00:00Z".into(),
                archived: false,
            }],
        );
        store.sync_session_completion_watermarks();

        // The currently selected project always stays expanded so its active session cannot vanish;
        // other idle folders and 48h-old folders stay collapsed; live task shows green dot and expands.
        let vm1 = project_space_index_vm(&store).unwrap();
        let p_idle = vm1.projects.iter().find(|p| p.id == "p-idle").unwrap();
        let p_recent1 = vm1.projects.iter().find(|p| p.id == "p-recent").unwrap();
        let p_old = vm1.projects.iter().find(|p| p.id == "p-old").unwrap();
        assert!(p_idle.is_selected && p_idle.is_expanded);
        assert!(!p_old.is_expanded && p_old.unreviewed_count == 0);
        assert!(p_recent1.is_expanded && p_recent1.has_live_execution);
        assert_eq!(
            p_recent1.sessions.iter().find(|s| s.session_id == "sub-1").unwrap().dot_cls,
            "live"
        );

        // User manually collapses p-recent while running, then sub-1 finishes -> turns blue & re-expands.
        store.folds.close("space_proj:p-recent");
        store.sessions_by_agent.get_mut("p-recent:explicit").unwrap()[1].has_live_task = false;
        store.update_clock_ms(Some(now_ms + 60_000));
        store.sync_session_completion_watermarks();

        let vm2 = project_space_index_vm(&store).unwrap();
        let p_recent2 = vm2.projects.iter().find(|p| p.id == "p-recent").unwrap();
        let sub2 = p_recent2.sessions.iter().find(|s| s.session_id == "sub-1").unwrap();
        assert_eq!(sub2.dot_cls, "unread");
        assert!(sub2.has_unreviewed);
        assert!(!sub2.is_history, "unreviewed session must stay out of history fold");
        assert!(p_recent2.is_expanded && p_recent2.unreviewed_count == 1);
        let html2 = emit_project_node_html(p_recent2);
        assert!(html2.contains("has-unread") && html2.contains(r#"dot unread"#) && html2.contains("已完成"));
        let session_main_start = html2
            .find(r#"<span class="session-main">"#)
            .expect("session-main rendered");
        let session_main_slice = &html2[session_main_start..];
        let unread_title_pos = session_main_slice
            .find(r#"<span class="session-title">"#)
            .expect("session-title rendered");
        let unread_dot_pos = session_main_slice
            .find(r#"<span class="dot unread""#)
            .expect("unread dot rendered");
        assert!(
            unread_title_pos < unread_dot_pos,
            "session title must appear before right-aligned status dot: {session_main_slice}"
        );
        let live_row_html = session_row_html(&SessionRowVm {
            dot_cls: "live",
            ..sub2.clone()
        });
        assert!(
            live_row_html.find(r#"<span class="session-title">"#).unwrap()
                < live_row_html.find(r#"<span class="dot live""#).unwrap(),
            "live session title must appear before right-aligned status dot: {live_row_html}"
        );

        // Manually collapsing a project with unreviewed completion keeps the blue folder badge visible.
        store.folds.close("space_proj:p-recent");
        let vm_coll = project_space_index_vm(&store).unwrap();
        let p_coll = vm_coll.projects.iter().find(|p| p.id == "p-recent").unwrap();
        assert!(!p_coll.is_expanded);
        let html_coll = emit_project_node_html(p_coll);
        assert!(html_coll.contains("is-unread") && html_coll.contains("已完成"));

        // Opening the session marks it seen, clears blue dot, and sets session_seen_dirty.
        store
            .apply_action(crate::store::UiV2Action::SelectChatSession {
                agent_key: "p-recent:explicit".into(),
                session_id: "sub-1".into(),
            })
            .unwrap();
        assert!(store.session_seen_dirty);
        store.folds.clear_collapsed("space_proj:p-recent");
        let vm3 = project_space_index_vm(&store).unwrap();
        let p_recent3 = vm3.projects.iter().find(|p| p.id == "p-recent").unwrap();
        assert_eq!(p_recent3.unreviewed_count, 0);
        assert!(
            p_recent3.is_selected && p_recent3.is_expanded,
            "selecting a session keeps its project folder expanded so the active row stays visible"
        );
        assert_eq!(
            p_recent3.sessions.iter().find(|s| s.session_id == "sub-1").unwrap().dot_cls,
            "idle"
        );
    }

    #[test]
    fn self_source_project_renders_dual_entries_with_pending_badge() {
        let mut store = UiV2AppStore::new(1280);
        store.projects.iter_mut().for_each(|p| p.is_self_source = p.id == "humanagent");
        store.upgrade_inbox.push(crate::store::UpgradeInboxItemVm {
            request_id: "upg-1".to_string(),
            target_plugin: "ha-ui".to_string(),
            category: "low_risk_plugin".to_string(),
            summary: "UI polish".to_string(),
            status: "pendingApproval".to_string(),
            ..crate::store::UpgradeInboxItemVm::default()
        });
        store.upgrade_inbox.push(crate::store::UpgradeInboxItemVm {
            request_id: "upg-2".to_string(),
            target_plugin: "ha-plugin-qqbot".to_string(),
            category: "high_risk_plugin".to_string(),
            summary: "Already done".to_string(),
            status: "completed".to_string(),
            ..crate::store::UpgradeInboxItemVm::default()
        });
        store.sessions_by_agent.insert(
            "humanagent:tech_master".to_string(),
            vec![ChatSessionSummary {
                session_id: "sess-tm-1".to_string(),
                title: "升级官主会话".to_string(),
                is_main: true,
                is_sub_session: false,
                updated_at: "2026-12-27T09:00:00Z".to_string(),
                last_message_preview: "升级任务".to_string(),
                accepts_external_ingress: true,
                has_live_task: true,
                archived: false,
            }],
        );
        store
            .apply_action(crate::store::UiV2Action::SelectProject {
                project_id: "humanagent".into(),
            })
            .unwrap();
        let html = render_space_index_chip(&store).unwrap();
        assert!(!html.contains("+ TechMaster"), "{html}");
        assert!(!html.contains(r#"data-create-chat-session="humanagent:explicit""#), "{html}");
        assert!(!html.contains(r#"data-create-chat-session="humanagent:tech_master""#), "{html}");
        assert_eq!(
            html.matches(r#"data-select-chat-session="sess-tm-1""#).count(),
            1,
            "TechMaster session must appear exactly once in sidebar (no duplicate quick-entry row): {html}"
        );
        // Non-source projects must NOT render a tech_master entry
        assert!(!html.contains("routecodex:tech_master"), "{html}");
        assert!(!html.contains("zterm:tech_master"), "{html}");
    }

    #[test]
    fn non_source_project_renders_only_explicit_entry() {
        let mut store = UiV2AppStore::new(1280);
        store.projects.iter_mut().for_each(|p| p.is_self_source = false);
        store
            .apply_action(crate::store::UiV2Action::SelectProject {
                project_id: "routecodex".into(),
            })
            .unwrap();
        let html = render_space_index_chip(&store).unwrap();
        assert!(!html.contains("+ TechMaster"), "{html}");
        assert!(!html.contains(":tech_master"), "{html}");
        assert!(!html.contains(r#"data-create-chat-session="routecodex:explicit""#), "{html}");
    }

    #[test]
    fn self_source_project_lists_all_tech_master_sessions_in_conversation_list() {
        let mut store = UiV2AppStore::new(1280);
        store.projects.iter_mut().for_each(|p| p.is_self_source = p.id == "humanagent");
        store.sessions_by_agent.insert(
            "humanagent:tech_master".to_string(),
            vec![
                ChatSessionSummary {
                    session_id: "main".to_string(),
                    title: "升级官主会话".to_string(),
                    is_main: true,
                    is_sub_session: false,
                    updated_at: "2026-12-26T09:00:00Z".to_string(),
                    last_message_preview: "初始化".to_string(),
                    accepts_external_ingress: false,
                    has_live_task: false,
                    archived: false,
                },
                ChatSessionSummary {
                    session_id: "sess-remote-tm".to_string(),
                    title: "另一台机器开的升级会话".to_string(),
                    is_main: false,
                    is_sub_session: false,
                    updated_at: "2026-12-26T10:00:00Z".to_string(),
                    last_message_preview: "升级调度排查".to_string(),
                    accepts_external_ingress: true,
                    has_live_task: true,
                    archived: false,
                },
            ],
        );
        store
            .apply_action(crate::store::UiV2Action::SelectProject {
                project_id: "humanagent".into(),
            })
            .unwrap();
        let html = render_space_index_chip(&store).unwrap();
        let list_start = html
            .find(r#"<div class="session-list">"#)
            .expect("session-list must exist");
        let list_html = &html[list_start..];
        assert!(
            list_html.contains(r#"data-select-chat-session="sess-remote-tm""#),
            "remote TechMaster session missing from conversation list: {list_html}"
        );
        assert!(
            list_html.contains(r#"data-chat-agent-key="humanagent:tech_master""#),
            "remote TechMaster agentKey missing: {list_html}"
        );
        assert!(list_html.contains("另一台机器开的升级会话"), "{list_html}");
        assert!(list_html.contains(r#"class="session-ic""#), "{list_html}");

        store
            .apply_action(crate::store::UiV2Action::OpenGlobalSearch {
                scope: Some("current".into()),
                project_id: Some("humanagent".into()),
            })
            .unwrap();
        store
            .apply_action(crate::store::UiV2Action::SetGlobalSearchQuery {
                query: "techmaster".into(),
            })
            .unwrap();
        let filtered_html = render_global_search_modal(&store);
        assert!(filtered_html.contains("sess-remote-tm"), "{filtered_html}");
    }

    #[test]
    fn tech_master_live_worker_on_main_does_not_leak_to_explicit_main_session() {
        let mut store = UiV2AppStore::new(1280);
        store.sse_store = crate::ops::sse_delta_sync_op::SseDeltaStore::default();
        store.approval_items.clear();
        store.projects.iter_mut().for_each(|p| p.is_self_source = p.id == "humanagent");
        store.sessions_by_agent.insert(
            "humanagent:explicit".to_string(),
            vec![ChatSessionSummary {
                session_id: "main".to_string(),
                title: "空闲交互主会话".to_string(),
                is_main: true,
                is_sub_session: false,
                updated_at: "2026-12-27T03:00:00Z".to_string(),
                last_message_preview: "旧结论".to_string(),
                accepts_external_ingress: false,
                has_live_task: false,
                archived: false,
            }],
        );
        store.sessions_by_agent.insert(
            "humanagent:tech_master".to_string(),
            vec![ChatSessionSummary {
                session_id: "main".to_string(),
                title: "TechMaster 升级主会话".to_string(),
                is_main: true,
                is_sub_session: false,
                updated_at: "2026-12-27T09:00:00Z".to_string(),
                last_message_preview: "接入契约已确认".to_string(),
                accepts_external_ingress: true,
                has_live_task: true,
                archived: false,
            }],
        );
        let mk_task = |tid: &str, parent: Option<&str>, role: Option<ha_types::SubagentRole>| {
            serde_json::from_value::<ha_types::TaskSnapshot>(serde_json::json!({
                "taskId": tid,
                "projectId": "humanagent",
                "agentKey": "humanagent:tech_master",
                "currentOwner": "humanagent:tech_master",
                "ownerEpoch": 1,
                "creatorId": "humanagent:tech_master",
                "parentTaskId": parent,
                "subagentRole": role,
                "sessionId": "main",
                "title": tid,
                "directive": "d",
                "status": "running",
                "createdAt": "2026-12-27T08:00:00Z",
                "updatedAt": "2026-12-27T09:00:00Z",
            }))
            .expect("valid task snapshot")
        };
        store.sse_store.upsert_task_snapshot(None, mk_task("task-tm-root", None, None));
        store.sse_store.upsert_task_snapshot(
            None,
            mk_task(
                "task-tm-w1",
                Some("task-tm-root"),
                Some(ha_types::SubagentRole::Worker),
            ),
        );

        let vm = project_space_index_vm(&store).unwrap();
        let proj = vm.projects.iter().find(|p| p.id == "humanagent").unwrap();
        let exp = proj.sessions.iter().find(|s| s.session_id == "main").unwrap();
        let tm = proj.tech_master_sessions.iter().find(|s| s.session_id == "main").unwrap();
        assert_eq!(tm.worker_count, 2);
        assert_eq!(tm.dot_cls, "live");
        assert!(tm.is_tech_master);
        assert_eq!(exp.worker_count, 0, "TechMaster worker must NOT leak to 交互 Agent");
        assert_eq!(exp.dot_cls, "idle", "Idle 交互 Agent must NOT turn green from TechMaster worker");
        assert!(!exp.is_tech_master);

        let html = emit_project_node_html(proj);
        assert!(html.contains("TechMaster") && html.contains("2 workers"), "{html}");
        assert!(html.contains("空闲交互主会话") && !html.contains("0 workers"), "{html}");
    }

    #[test]
    fn archived_sessions_hidden_from_sidebar_found_in_search_and_restorable() {
        let mut store = UiV2AppStore::new(1280);
        store.live_sync_enabled = false;
        store.sse_store = crate::ops::sse_delta_sync_op::SseDeltaStore::default();
        store.approval_items.clear();
        store.boot_now_ms = UiV2AppStore::parse_timestamp_ms("2026-12-27T10:00:00Z").unwrap();
        store.sessions_by_agent.insert(
            "humanagent:explicit".to_string(),
            vec![
                ChatSessionSummary {
                    session_id: "main".to_string(),
                    title: "活跃主会话".to_string(),
                    is_main: true,
                    is_sub_session: false,
                    updated_at: "2026-12-27T09:00:00Z".to_string(),
                    last_message_preview: "".to_string(),
                    accepts_external_ingress: true,
                    has_live_task: false,
                    archived: false,
                },
                ChatSessionSummary {
                    session_id: "arch-1".to_string(),
                    title: "已归档设计讨论".to_string(),
                    is_main: false,
                    is_sub_session: false,
                    updated_at: "2026-12-22T10:00:00Z".to_string(),
                    last_message_preview: "归档内容".to_string(),
                    accepts_external_ingress: false,
                    has_live_task: false,
                    archived: true,
                },
            ],
        );

        let sidebar_html = render_space_index_chip(&store).unwrap();
        assert!(sidebar_html.contains("活跃主会话"), "{sidebar_html}");
        assert!(sidebar_html.contains(r#"class="session-swipe-item""#), "{sidebar_html}");
        assert!(sidebar_html.contains(r#"data-archive-chat-session="main""#), "{sidebar_html}");
        assert!(sidebar_html.contains(r#"data-delete-chat-session="main""#), "{sidebar_html}");
        assert!(sidebar_html.contains(r#"<span class="session-age tabular">1h</span>"#), "{sidebar_html}");
        assert!(!sidebar_html.contains("已归档设计讨论"), "archived session must be hidden from normal sidebar: {sidebar_html}");

        // Global search includes archived sessions with badge + restore button
        store
            .apply_action(crate::store::UiV2Action::OpenGlobalSearch {
                scope: Some("current".into()),
                project_id: Some("humanagent".into()),
            })
            .unwrap();
        store
            .apply_action(crate::store::UiV2Action::SetGlobalSearchQuery {
                query: "归档".into(),
            })
            .unwrap();
        let modal = render_global_search_modal(&store);
        assert!(modal.contains("已归档"), "{modal}");
        assert!(modal.contains(r#"data-restore-chat-session="arch-1""#), "{modal}");

        // Restore brings it back to normal sidebar list
        store
            .apply_action(crate::store::UiV2Action::RestoreChatSession {
                agent_key: "humanagent:explicit".into(),
                session_id: "arch-1".into(),
            })
            .unwrap();
        let after_restore = render_space_index_chip(&store).unwrap();
        assert!(after_restore.contains("已归档设计讨论"), "restored session must reappear in sidebar: {after_restore}");
        assert!(!after_restore.contains(r#"class="session-arch-tag">已归档</span>"#), "{after_restore}");
    }

    #[test]
    fn session_right_slot_shows_blue_unread_dot_or_relative_age() {
        let mut store = UiV2AppStore::new(1280);
        store.live_sync_enabled = false;
        store.sse_store = crate::ops::sse_delta_sync_op::SseDeltaStore::default();
        store.approval_items.clear();
        store.active_agent_key = "other:explicit".into();
        store.boot_now_ms = UiV2AppStore::parse_timestamp_ms("2026-12-27T10:00:00Z").unwrap();
        store.sessions_by_agent.insert(
            "humanagent:explicit".to_string(),
            vec![
                ChatSessionSummary {
                    session_id: "s-unread".to_string(),
                    title: "未读会话".to_string(),
                    is_main: false,
                    is_sub_session: false,
                    updated_at: "2026-12-27T09:50:00Z".to_string(),
                    last_message_preview: "已完成".to_string(),
                    accepts_external_ingress: false,
                    has_live_task: false,
                    archived: false,
                },
                ChatSessionSummary {
                    session_id: "s-read".to_string(),
                    title: "已读会话".to_string(),
                    is_main: false,
                    is_sub_session: false,
                    updated_at: "2026-12-22T10:00:00Z".to_string(),
                    last_message_preview: "旧消息".to_string(),
                    accepts_external_ingress: false,
                    has_live_task: false,
                    archived: false,
                },
            ],
        );
        store.session_seen_at_ms.insert(
            "humanagent:explicit#s-unread".to_string(),
            UiV2AppStore::parse_timestamp_ms("2026-12-27T09:00:00Z").unwrap(),
        );
        store.session_seen_at_ms.insert(
            "humanagent:explicit#s-read".to_string(),
            UiV2AppStore::parse_timestamp_ms("2026-12-27T09:00:00Z").unwrap(),
        );
        let vm = project_space_index_vm(&store).unwrap();
        let proj = vm.projects.iter().find(|p| p.id == "humanagent").unwrap();
        let unread_row = proj.sessions.iter().find(|s| s.session_id == "s-unread").unwrap();
        let read_row = proj.sessions.iter().find(|s| s.session_id == "s-read").unwrap();
        assert_eq!(unread_row.dot_cls, "unread");
        assert_eq!(read_row.dot_cls, "idle");
        let unread_html = session_row_html(unread_row);
        let read_html = session_row_html(read_row);
        assert!(unread_html.contains(r#"<span class="dot unread" aria-label="未读更新"></span>"#), "{unread_html}");
        assert!(read_html.contains(r#"<span class="session-age tabular">5d</span>"#), "{read_html}");
    }

    #[test]
    fn startup_ignores_historical_completions_without_read_watermark() {
        let mut store = UiV2AppStore::new(1280);
        store.live_sync_enabled = false;
        store.sse_store = crate::ops::sse_delta_sync_op::SseDeltaStore::default();
        store.approval_items.clear();
        store.active_agent_key = "other:explicit".into();
        store.boot_now_ms = UiV2AppStore::parse_timestamp_ms("2026-12-29T12:00:00Z").unwrap();
        store.sessions_by_agent.insert(
            "humanagent:explicit".to_string(),
            vec![
                ChatSessionSummary {
                    session_id: "main".to_string(),
                    title: "主会话".to_string(),
                    is_main: true,
                    is_sub_session: false,
                    updated_at: "2026-12-29T11:58:00Z".to_string(),
                    last_message_preview: "历史完成结果".to_string(),
                    accepts_external_ingress: true,
                    has_live_task: false,
                    archived: false,
                },
                ChatSessionSummary {
                    session_id: "sub-old".to_string(),
                    title: "旧子会话".to_string(),
                    is_main: false,
                    is_sub_session: true,
                    updated_at: "2026-12-29T11:30:00Z".to_string(),
                    last_message_preview: "旧结果".to_string(),
                    accepts_external_ingress: false,
                    has_live_task: false,
                    archived: false,
                },
            ],
        );
        store.sync_session_completion_watermarks();

        let vm = project_space_index_vm(&store).unwrap();
        let proj = vm.projects.iter().find(|p| p.id == "humanagent").unwrap();
        assert_eq!(proj.unreviewed_count, 0, "boot must not mark historical completions unread");
        for row in &proj.sessions {
            assert_eq!(row.dot_cls, "idle", "startup historical session must not show blue/green dot: {}", row.session_id);
            assert!(!row.has_unreviewed, "startup historical session must be treated as reviewed: {}", row.session_id);
        }
        let html = emit_space_index_html(vm).unwrap();
        assert!(!html.contains(r#"<span class="dot unread""#), "startup must not render unread dots: {html}");
    }

    #[test]
    fn viewed_completion_stays_read_across_restart_and_new_completion_marks_unread() {
        let mk_session = |updated_at: &str, live: bool| ChatSessionSummary {
            session_id: "main".to_string(),
            title: "主会话".to_string(),
            is_main: true,
            is_sub_session: false,
            updated_at: updated_at.to_string(),
            last_message_preview: "完成结果".to_string(),
            accepts_external_ingress: true,
            has_live_task: live,
            archived: false,
        };
        let mut store = UiV2AppStore::new(1280);
        store.live_sync_enabled = false;
        store.sse_store = crate::ops::sse_delta_sync_op::SseDeltaStore::default();
        store.approval_items.clear();
        store.active_agent_key = "other:explicit".into();
        let t0 = UiV2AppStore::parse_timestamp_ms("2026-12-29T12:00:00Z").unwrap();
        store.boot_now_ms = t0;
        store.sessions_by_agent.insert("humanagent:explicit".into(), vec![mk_session("2026-12-29T11:59:00Z", true)]);
        store.sync_session_completion_watermarks();
        store.update_clock_ms(Some(t0 + 60_000));
        store.sessions_by_agent.get_mut("humanagent:explicit").unwrap()[0] = mk_session("2026-12-29T12:01:00Z", false);
        store.sync_session_completion_watermarks();
        let vm_live_done = project_space_index_vm(&store).unwrap();
        let row_done = vm_live_done
            .projects
            .iter()
            .find(|p| p.id == "humanagent")
            .unwrap()
            .sessions
            .iter()
            .find(|s| s.session_id == "main")
            .unwrap();
        assert_eq!(row_done.dot_cls, "unread", "new background completion must show blue dot");

        // Opening the completed session clears the blue dot and persists the read watermark.
        store.mark_session_seen("humanagent:explicit", "main");
        assert!(store.session_seen_dirty);
        let vm_read = project_space_index_vm(&store).unwrap();
        let row_read = vm_read
            .projects
            .iter()
            .find(|p| p.id == "humanagent")
            .unwrap()
            .sessions
            .iter()
            .find(|s| s.session_id == "main")
            .unwrap();
        assert!(!row_read.has_unreviewed, "viewed completion must clear unread state");
        assert_eq!(row_read.dot_cls, "idle");

        // Restart with the persisted watermark: the already-viewed completion stays read.
        let seen_map = store.session_seen_at_ms.clone();
        let t1 = UiV2AppStore::parse_timestamp_ms("2026-12-29T12:05:00Z").unwrap();
        let mut restarted = UiV2AppStore::new(1280);
        restarted.live_sync_enabled = false;
        restarted.sse_store = crate::ops::sse_delta_sync_op::SseDeltaStore::default();
        restarted.approval_items.clear();
        restarted.active_agent_key = "other:explicit".into();
        restarted.boot_now_ms = t1;
        restarted.hydrate_session_seen_map(Some(t1), seen_map);
        restarted
            .sessions_by_agent
            .insert("humanagent:explicit".into(), vec![mk_session("2026-12-29T12:01:00Z", false)]);
        restarted.sync_session_completion_watermarks();
        let vm_restart = project_space_index_vm(&restarted).unwrap();
        let row_restart = vm_restart
            .projects
            .iter()
            .find(|p| p.id == "humanagent")
            .unwrap()
            .sessions
            .iter()
            .find(|s| s.session_id == "main")
            .unwrap();
        assert_eq!(row_restart.dot_cls, "idle", "viewed completion must not turn blue after restart");

        // A later completion after the read watermark surfaces the blue dot again.
        restarted.sessions_by_agent.get_mut("humanagent:explicit").unwrap()[0] = mk_session("2026-12-29T12:04:00Z", true);
        restarted.sync_session_completion_watermarks();
        restarted.update_clock_ms(Some(t1 + 60_000));
        restarted.sessions_by_agent.get_mut("humanagent:explicit").unwrap()[0] = mk_session("2026-12-29T12:06:00Z", false);
        restarted.sync_session_completion_watermarks();
        let vm_new = project_space_index_vm(&restarted).unwrap();
        let row_new = vm_new
            .projects
            .iter()
            .find(|p| p.id == "humanagent")
            .unwrap()
            .sessions
            .iter()
            .find(|s| s.session_id == "main")
            .unwrap();
        assert_eq!(row_new.dot_cls, "unread", "completion after last viewed event must show blue dot again");
    }

    #[test]
    fn ticket_sub_sessions_never_mark_unread_and_archived_excluded_from_count() {
        let mut store = UiV2AppStore::demo(1280);
        store.boot_now_ms = UiV2AppStore::parse_timestamp_ms("2026-12-28T12:00:00Z").unwrap();
        store.sessions_by_agent.insert(
            "humanagent:explicit".to_string(),
            vec![
                ChatSessionSummary {
                    session_id: "main".to_string(),
                    title: "主会话".to_string(),
                    is_main: true,
                    is_sub_session: false,
                    updated_at: "2026-12-28T11:50:00Z".to_string(),
                    last_message_preview: "主线".to_string(),
                    accepts_external_ingress: true,
                    has_live_task: false,
                    archived: false,
                },
                ChatSessionSummary {
                    session_id: "tkt-proj-abc-0001".to_string(),
                    title: "[来自 Foo] OTA".to_string(),
                    is_main: false,
                    is_sub_session: true,
                    updated_at: "2026-12-28T11:55:00Z".to_string(),
                    last_message_preview: "机对机工单".to_string(),
                    accepts_external_ingress: false,
                    has_live_task: false,
                    archived: false,
                },
                ChatSessionSummary {
                    session_id: "tkt-proj-abc-0002".to_string(),
                    title: "[来自 Foo] Old".to_string(),
                    is_main: false,
                    is_sub_session: true,
                    updated_at: "2026-12-28T11:00:00Z".to_string(),
                    last_message_preview: "已归档".to_string(),
                    accepts_external_ingress: false,
                    has_live_task: false,
                    archived: true,
                },
            ],
        );
        let vm = project_space_index_vm(&store).unwrap();
        let proj = vm.projects.iter().find(|p| p.id == "humanagent").unwrap();
        let tkt_row = proj
            .sessions
            .iter()
            .find(|s| s.session_id == "tkt-proj-abc-0001")
            .unwrap();
        assert!(!tkt_row.has_unreviewed, "ticket sub-session must never mark unread");
        assert!(tkt_row.is_history, "idle ticket sub-session must fold into history");

        let html = emit_space_index_html(vm).unwrap();
        let expected_count: usize = project_space_index_vm(&store)
            .unwrap()
            .projects
            .iter()
            .map(|p| {
                p.sessions.iter().filter(|s| !s.archived).count()
                    + p.tech_master_sessions.iter().filter(|s| !s.archived).count()
            })
            .sum::<usize>()
            + project_space_index_vm(&store)
                .unwrap()
                .ceo
                .as_ref()
                .map(|c| c.sessions.iter().filter(|s| !s.archived).count())
                .unwrap_or(0);
        assert!(
            html.contains(&format!(r#"<span class="sb-session-count">{expected_count}</span>"#)),
            "sidebar count must exclude archived sessions (expected {expected_count})"
        );
    }

    #[test]
    fn left_rail_online_counts_sum_to_global_including_ceo_patrol_memory_excluding_offline() {
        let mut store = UiV2AppStore::new(1440);
        crate::live_sync::clear_demo_seeds_for_live_mode(&mut store);
        store.scene = PrimaryScene::CeoOriginHome;
        store.active_project_id = "global".into();
        store.active_agent_key = "global:ceo".into();
        store.projects = vec![crate::store::WorkspaceProjectEntry {
            id: "proj-a".into(),
            name: "Alpha".into(),
            raw_name: "Alpha".into(),
            workspace_id: "ws-a".into(),
            workspace_group: "WS".into(),
            host_id: "local".into(),
            cwd: "/srv/alpha".into(),
            pinned: false,
            paused: false,
            high_concurrency: false,
            max_concurrency: 1,
            berserk_mode: false,
            auto_dispatch_bugs_enabled: false,
            auto_dispatch_idle_threshold: 0,
            auto_dispatch_cooldown_secs: 0,
            running_count: 0,
            alert_count: 0,
            explicit_agent_key: "proj-a:explicit".into(),
            is_self_source: false,
            agents: Vec::new(),
        }];
        let mk_task = |tid: &str, pid: &str, ak: &str, role: Option<&str>, status: &str, stage: Option<&str>| {
            serde_json::from_value::<TaskSnapshot>(serde_json::json!({
                "taskId": tid,
                "title": tid,
                "directive": "d",
                "projectId": pid,
                "agentKey": ak,
                "currentOwner": ak,
                "subagentRole": role,
                "sessionId": "main",
                "ownerEpoch": 1,
                "status": status,
                "stage": stage,
                "createdAt": "2026-12-28T10:00:00Z",
                "updatedAt": "2026-12-28T10:01:00Z"
            }))
            .unwrap()
        };
        let seed = [
            // proj-a: 4 online (running worker, waiting explicit, queued patrol, queued memory)
            ("t-a-run-worker", "proj-a", "proj-a:implicit", Some("worker"), "running", Some("executing"), Some(ha_types::AgentRuntimeStatus::Busy)),
            ("t-a-wait-exp", "proj-a", "proj-a:explicit", None, "waiting", Some("executing"), Some(ha_types::AgentRuntimeStatus::Idle)),
            ("t-a-patrol", "proj-a", "global:patrol", None, "queued", Some("dispatching"), Some(ha_types::AgentRuntimeStatus::Idle)),
            ("t-a-memory", "proj-a", "global:memory", None, "queued", Some("dispatching"), Some(ha_types::AgentRuntimeStatus::Idle)),
            ("t-a-offline", "proj-a", "proj-a:implicit", Some("worker"), "running", Some("executing"), Some(ha_types::AgentRuntimeStatus::Offline)),
            ("t-a-done", "proj-a", "proj-a:implicit", None, "succeeded", Some("closed"), Some(ha_types::AgentRuntimeStatus::Offline)),
            // global (CEO domain): 4 online (waiting ceo, 2 running implicit workers, queued patrol)
            ("t-g-ceo-wait", "global", "global:ceo", None, "waiting", Some("executing"), Some(ha_types::AgentRuntimeStatus::Idle)),
            ("t-g-imp-w1", "global", "global:implicit", Some("worker"), "running", Some("executing"), Some(ha_types::AgentRuntimeStatus::Busy)),
            ("t-g-imp-w2", "global", "global:implicit", Some("worker"), "running", Some("executing"), Some(ha_types::AgentRuntimeStatus::Busy)),
            ("t-g-patrol", "global", "global:patrol", None, "queued", Some("dispatching"), Some(ha_types::AgentRuntimeStatus::Idle)),
            ("t-g-offline", "global", "global:implicit", Some("worker"), "running", Some("executing"), Some(ha_types::AgentRuntimeStatus::Offline)),
        ];
        for (tid, pid, ak, role, status, stage, rt) in seed {
            store.sse_store.upsert_task_snapshot(None, mk_task(tid, pid, ak, role, status, stage));
            if let Some(st) = rt {
                store.task_runtime_status.insert(tid.into(), st);
            }
        }

        let vm = project_space_index_vm(&store).unwrap();
        let ceo = vm.ceo.as_ref().unwrap();
        let proj_a = vm.projects.iter().find(|p| p.id == "proj-a").unwrap();
        assert_eq!(ceo.worker_count, 2, "CEO row must count only the 2 genuinely running global tasks");
        assert_eq!(proj_a.worker_count, 1, "project row must count only the 1 running task (not waiting/queued patrol/memory/offline)");
        let left_html = emit_space_index_html(vm.clone()).unwrap();
        assert!(left_html.contains("2 workers"), "CEO pin must show 2 workers: {left_html}");
        assert!(
            left_html.contains("后台 +1") || left_html.contains("1 worker"),
            "expanded project must show unlisted 后台 +1 or single session badge without duplicating: {left_html}"
        );
        let shell_html = crate::chips::app_shell_chip::render_app_shell_chip(&store).unwrap();
        assert!(shell_html.contains("3 Workers"), "global topbar must match ceo (2) + projects (1) = 3 running Workers: {shell_html}");
        assert!(shell_html.contains(r#"data-open-drawer="global_workers""#), "{shell_html}");
        assert_eq!(ceo.worker_count + proj_a.worker_count, 3);
    }

    #[test]
    fn archive_project_main_optimistically_hides_while_ceo_main_stays_protected() {
        let mut store = UiV2AppStore::new(1280);
        store.live_sync_enabled = false;
        store.projects = vec![crate::store::WorkspaceProjectEntry {
            id: "proj-a".into(),
            name: "Alpha".into(),
            raw_name: "Alpha".into(),
            workspace_id: "ws".into(),
            workspace_group: "ws".into(),
            host_id: "local".into(),
            cwd: "/tmp/proj-a".into(),
            pinned: false,
            paused: false,
            high_concurrency: false,
            max_concurrency: 1,
            berserk_mode: false,
            auto_dispatch_bugs_enabled: false,
            auto_dispatch_idle_threshold: 0,
            auto_dispatch_cooldown_secs: 0,
            running_count: 0,
            alert_count: 0,
            explicit_agent_key: "proj-a:explicit".into(),
            is_self_source: false,
            agents: vec![],
        }];
        store.active_project_id = "proj-a".into();
        store.active_agent_key = "proj-a:explicit".into();
        store.active_session_id = "main".into();
        store.sessions_by_agent.insert(
            "proj-a:explicit".into(),
            vec![ChatSessionSummary {
                session_id: "main".into(),
                title: "项目主会话".into(),
                is_main: true,
                is_sub_session: false,
                has_live_task: false,
                accepts_external_ingress: true,
                last_message_preview: String::new(),
                updated_at: "2026-12-28T10:00:00Z".into(),
                archived: false,
            }],
        );
        store.sessions_by_agent.insert(
            "global:ceo".into(),
            vec![ChatSessionSummary {
                session_id: "main".into(),
                title: "CEO主会话".into(),
                is_main: true,
                is_sub_session: false,
                has_live_task: false,
                accepts_external_ingress: true,
                last_message_preview: String::new(),
                updated_at: "2026-12-28T10:00:00Z".into(),
                archived: false,
            }],
        );

        store
            .apply_action(crate::store::UiV2Action::ArchiveChatSession {
                agent_key: "proj-a:explicit".into(),
                session_id: "main".into(),
            })
            .unwrap();
        let proj_main = store
            .sessions_by_agent
            .get("proj-a:explicit")
            .unwrap()
            .iter()
            .find(|s| s.session_id == "main")
            .unwrap();
        assert!(proj_main.archived, "project main session must be archived optimistically");
        let html = render_space_index_chip(&store).unwrap();
        assert!(
            !html.contains("项目主会话"),
            "archived project main session must disappear from sidebar: {html}"
        );

        store
            .apply_action(crate::store::UiV2Action::ArchiveChatSession {
                agent_key: "global:ceo".into(),
                session_id: "main".into(),
            })
            .unwrap();
        let ceo_main = store
            .sessions_by_agent
            .get("global:ceo")
            .unwrap()
            .iter()
            .find(|s| s.session_id == "main")
            .unwrap();
        assert!(!ceo_main.archived, "CEO main session must remain protected");
    }

    #[test]
    fn archived_or_waiting_sessions_never_show_running_and_scheduled_shows_clock_icon() {
        let mut store = UiV2AppStore::new(1280);
        store.live_sync_enabled = false;
        store.sse_store = crate::ops::sse_delta_sync_op::SseDeltaStore::default();
        store.approval_items.clear();
        store.active_intakes.clear();
        store.pending_submission = None;
        store.projects = vec![crate::store::WorkspaceProjectEntry {
            id: "proj-news".into(),
            name: "每日科技早晚报".into(),
            raw_name: "每日科技早晚报".into(),
            workspace_id: "ws".into(),
            workspace_group: "ws".into(),
            host_id: "local".into(),
            cwd: "/tmp/proj-news".into(),
            pinned: false,
            paused: false,
            high_concurrency: false,
            max_concurrency: 1,
            berserk_mode: false,
            auto_dispatch_bugs_enabled: false,
            auto_dispatch_idle_threshold: 0,
            auto_dispatch_cooldown_secs: 0,
            running_count: 0,
            alert_count: 0,
            explicit_agent_key: "proj-news:explicit".into(),
            is_self_source: false,
            agents: vec![],
        }];
        store.sessions_by_agent.insert(
            "proj-news:explicit".into(),
            vec![
                ChatSessionSummary {
                    session_id: "main".into(),
                    title: "主会话".into(),
                    is_main: true,
                    is_sub_session: false,
                    has_live_task: false,
                    accepts_external_ingress: true,
                    last_message_preview: String::new(),
                    updated_at: "2026-12-28T10:00:00Z".into(),
                    archived: false,
                },
                ChatSessionSummary {
                    session_id: "tkt-ceo-0041".into(),
                    title: "已归档工单".into(),
                    is_main: false,
                    is_sub_session: true,
                    has_live_task: true,
                    accepts_external_ingress: false,
                    last_message_preview: String::new(),
                    updated_at: "2026-12-28T10:00:00Z".into(),
                    archived: true,
                },
            ],
        );
        let waiting_snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-wait-news",
            "title": "等待中任务",
            "directive": "d",
            "projectId": "proj-news",
            "agentKey": "proj-news:explicit",
            "currentOwner": "proj-news:explicit",
            "sessionId": "main",
            "ownerEpoch": 1,
            "status": "waiting",
            "stage": "executing",
            "createdAt": "2026-12-28T10:00:00Z",
            "updatedAt": "2026-12-28T10:01:00Z"
        }))
        .unwrap();
        store.sse_store.upsert_task_snapshot(None, waiting_snap);
        store
            .task_runtime_status
            .insert("task-wait-news".into(), ha_types::AgentRuntimeStatus::Idle);

        let vm = project_space_index_vm(&store).unwrap();
        let proj = vm.projects.iter().find(|p| p.id == "proj-news").unwrap();
        assert!(
            !proj.has_live_execution,
            "archived has_live_task or waiting/idle task must NOT mark project live"
        );
        let html = emit_project_node_html(proj);
        assert!(!html.contains("运行中"), "idle project must NEVER show 运行中: {html}");

        // Scheduled timer / enabled patrol job shows monochrome clock icon, never 运行中.
        store.scheduled_timer_counts_by_project.insert("proj-news".into(), 2);
        let vm_sched = project_space_index_vm(&store).unwrap();
        let proj_sched = vm_sched.projects.iter().find(|p| p.id == "proj-news").unwrap();
        assert_eq!(proj_sched.scheduled_count, 2);
        assert!(!proj_sched.has_live_execution);
        let html_sched = emit_project_node_html(proj_sched);
        assert!(
            html_sched.contains(r#"class="proj-schedule-badge""#),
            "scheduled project must render monochrome clock badge: {html_sched}"
        );
        assert!(
            !html_sched.contains("运行中"),
            "scheduled project must NEVER show 运行中: {html_sched}"
        );
    }

    #[test]
    fn archiving_sole_project_main_hides_from_strip_and_archives_tasks_and_approvals() {
        let mut store = UiV2AppStore::new(1280);
        store.live_sync_enabled = false;
        store.sse_store = crate::ops::sse_delta_sync_op::SseDeltaStore::default();
        store.projects = vec![crate::store::WorkspaceProjectEntry {
            id: "proj-hide".into(),
            name: "HideMe".into(),
            raw_name: "HideMe".into(),
            workspace_id: "ws".into(),
            workspace_group: "ws".into(),
            host_id: "local".into(),
            cwd: "/tmp/proj-hide".into(),
            pinned: false,
            paused: false,
            high_concurrency: true,
            max_concurrency: 5,
            berserk_mode: false,
            auto_dispatch_bugs_enabled: false,
            auto_dispatch_idle_threshold: 0,
            auto_dispatch_cooldown_secs: 0,
            running_count: 0,
            alert_count: 0,
            explicit_agent_key: "proj-hide:explicit".into(),
            is_self_source: false,
            agents: vec![],
        }];
        store.active_project_id = "proj-hide".into();
        store.active_agent_key = "proj-hide:explicit".into();
        store.active_session_id = "main".into();
        store.sessions_by_agent.insert(
            "proj-hide:explicit".into(),
            vec![ChatSessionSummary {
                session_id: "main".into(),
                title: "待归档主会话".into(),
                is_main: true,
                is_sub_session: false,
                has_live_task: false,
                accepts_external_ingress: true,
                last_message_preview: String::new(),
                updated_at: "2026-12-28T10:00:00Z".into(),
                archived: false,
            }],
        );
        let task: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-hide-1",
            "title": "关联待办任务",
            "directive": "d",
            "projectId": "proj-hide",
            "agentKey": "proj-hide:explicit",
            "currentOwner": "proj-hide:explicit",
            "sessionId": "main",
            "ownerEpoch": 1,
            "status": "waiting",
            "waitingQuestion": "需要审批?",
            "createdAt": "2026-12-28T10:00:00Z",
            "updatedAt": "2026-12-28T10:01:00Z"
        }))
        .unwrap();
        store.sse_store.upsert_task_snapshot(None, task);
        store.approval_items.push(crate::store::ApprovalInboxItem {
            id: "task-hide-1".into(),
            ticket_id: "TKT-1".into(),
            project_id: "proj-hide".into(),
            project_name: "HideMe".into(),
            issued_by: "proj-hide:explicit".into(),
            origin_initiator: "proj-hide:explicit".into(),
            is_ceo_initiated: false,
            kind_tag: "[待审批]".into(),
            title: "关联待办任务".into(),
            reason: "需要审批?".into(),
            options: vec![],
            reviewer_hint: String::new(),
        });

        // Sidebar project menu exposes max_concurrency with clear hint.
        store
            .apply_action(crate::store::UiV2Action::ToggleFold {
                fold_key: "proj_menu:proj-hide".into(),
            })
            .unwrap();
        let menu_html = render_space_index_chip(&store).unwrap();
        assert!(
            menu_html.contains(r#"data-proj-field="max_concurrency""#),
            "project menu must expose max_concurrency input: {menu_html}"
        );
        assert!(
            menu_html.contains("交互 Agent + Lead + Worker 总在线并发路数"),
            "project menu must explain online total cap: {menu_html}"
        );

        // Archive sole main session: must vanish from sessions_for_agent, sidebar, approvals, and mark task archived.
        store
            .apply_action(crate::store::UiV2Action::ArchiveChatSession {
                agent_key: "proj-hide:explicit".into(),
                session_id: "main".into(),
            })
            .unwrap();
        assert!(
            store.sessions_for_agent("proj-hide:explicit").is_empty(),
            "hydrated all-archived agent must NOT synthesize fake 主会话"
        );
        assert!(
            store.sse_store.get_task("task-hide-1").unwrap().archived,
            "archiving session must optimistically archive its tasks"
        );
        assert!(
            store.approvals_for_project("proj-hide").is_empty(),
            "archiving session must remove its approvals from inbox"
        );
    }

    #[test]
    fn sidebar_header_renders_power_mode_toggle_beside_global_pause() {
        let mut store = UiV2AppStore::demo(1280);
        store.remote_flags.low_power_mode = false;
        let normal_html = render_space_index_chip(&store).unwrap();
        assert!(
            normal_html.contains(r#"<div class="sb-top-actions">"#),
            "sb-top-actions wrapper missing: {normal_html}"
        );
        let pwr_pos = normal_html
            .find(r#"id="btn-low-power-toggle""#)
            .expect("power mode button must exist");
        let pause_pos = normal_html
            .find(r#"id="btn-pause-all""#)
            .expect("pause button must exist");
        assert!(pwr_pos < pause_pos, "power mode toggle must sit right beside global Pause");
        assert!(
            normal_html.contains(r#"data-remote-flag="low_power""#)
                && normal_html.contains(r#"aria-pressed="false""#)
                && normal_html.contains(r#"<span class="power-mode-label">正常</span>"#),
            "normal power mode button attributes/label mismatch: {normal_html}"
        );

        store.remote_flags.low_power_mode = true;
        let low_html = render_space_index_chip(&store).unwrap();
        assert!(
            low_html.contains(r#"power-mode-btn compact is-low-power"#)
                && low_html.contains(r#"aria-pressed="true""#)
                && low_html.contains(r#"<span class="power-mode-label">低功耗</span>"#),
            "low power active state attributes/label mismatch: {low_html}"
        );
    }
}
