//! Tier-2 Composite Surface Chip `C3 BorderlessStreamChip` (`O12 UiCircuit2 + MC01 + MC02 + MC05 + MC06 + MC07 + O08 + O10`).
//!
//! Renders the pure `#000000` borderless center conversation canvas across all 3 `PrimaryScene`s,
//! including Startup Inference Gate resolution, Older Chat History pagination, Session Fork/Rerun/Stop,
//! and full Task Detail + Auditor/Stall/Approval actions.

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::{
    render_chip_btn, render_chip_btn_strip, render_dot_label, render_empty_group_notice,
    render_endpoint_account_chip, render_execution_chain_svg, render_fold_trigger,
    render_history_footer_link, render_live_task_tree_html, render_planar_group_box,
    render_present_deck_html, render_sec_label, render_sec_label_raw, render_tool_trace_fold,
    ChipBtn, DiscoveredHostNode, PlanarGroupRow,
};
use crate::ops::{
    build_task_tree_nodes, classify_task_timeline_bucket, escape_html, is_role_always_visible,
    is_task_currently_active, render_safe_markdown_html, resolve_role_display_label,
    task_dot_css_class, task_status_short_label, ui_l0_dom_projection, ui_l0_view_guard,
    ClientConnectionState, FoldSet, PrimaryScene, RemoteAuthIssueKind, TaskTimelineBucket,
    UiL0DomProjection, UiL0ViewGuard, UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use crate::store::{
    ActiveIntakeEntry, ApprovalInboxItem, AskUserCard, ConversationTurnEntry,
    PendingSubmissionEntry, QueuedPromptEntry, TaskDetailView, TaskLiveTelemetry, UiV2AppStore,
};
use ha_types::TaskSnapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CeoPulseBucket {
    Alert,
    Live,
    Idle,
}

pub struct CeoPulseProjectView<'a> {
    pub id: &'a str,
    pub name: String,
    pub bucket: CeoPulseBucket,
    pub status_text: String,
    pub summary_line: String,
    pub running_count: usize,
    pub approval_count: usize,
    pub active_tasks: Vec<&'a TaskSnapshot>,
}

pub struct RoleTabView {
    pub key: String,
    pub label: String,
    pub dot_cls: Option<&'static str>,
    pub is_active: bool,
}

pub struct StreamCanvasViewModel<'a> {
    pub scene: PrimaryScene,
    pub daemon_base_url: &'a str,
    pub conn: &'a ClientConnectionState,
    pub hosts: &'a [DiscoveredHostNode],
    pub auth_issue: Option<RemoteAuthIssueKind>,
    pub active_agent_key: &'a str,
    pub header_title: String,
    pub header_subtitle: String,
    pub startup_gate_reason: Option<&'a str>,
    pub status_notice: Option<&'a str>,
    pub role_tabs: Vec<RoleTabView>,
    pub session_has_live_task: bool,
    pub has_older_chat: bool,
    pub ceo_pulse_projects: Vec<CeoPulseProjectView<'a>>,
    pub ceo_global_active_tasks: Vec<&'a TaskSnapshot>,
    pub project_active_tasks: Vec<&'a TaskSnapshot>,
    pub project_history_count: usize,
    pub turns: &'a [ConversationTurnEntry],
    pub folds: &'a FoldSet,
    pub drill_task_id: Option<&'a str>,
    pub drill_task: Option<&'a TaskSnapshot>,
    pub drill_detail: Option<&'a TaskDetailView>,
    pub drill_role_label: String,
    pub drill_owner_agent_key: Option<String>,
    pub drill_owner_label: String,
    pub drill_project_id: Option<String>,
    pub drill_project_name: String,
    pub live_hydrating: bool,
    pub total_projected_approvals_count: usize,
    pub scene_approvals: Vec<&'a ApprovalInboxItem>,
    pub show_scroll_jump_pill: bool,
    pub unread_below_count: u32,
    pub session_active_intakes: Vec<&'a ActiveIntakeEntry>,
    pub pending_submission: Option<&'a PendingSubmissionEntry>,
    pub queued_prompts: &'a [QueuedPromptEntry],
    pub primary_live_task: Option<&'a TaskSnapshot>,
    pub primary_live_telemetry: Option<&'a TaskLiveTelemetry>,
    pub primary_live_detail: Option<&'a TaskDetailView>,
}

fn clean_role_tab_label(raw_name: &str, raw_role: &str) -> String {
    let name = raw_name.trim();
    if !name.is_empty() && !name.contains(':') && !name.starts_with("proj-") {
        name.to_string()
    } else {
        resolve_role_display_label(raw_role).to_string()
    }
}

fn project_stream_vm(store: &UiV2AppStore) -> Result<StreamCanvasViewModel<'_>, String> {
    let turns = store.turns_for_active_session();
    let all_tasks: Vec<&TaskSnapshot> = store.sse_store.tasks().values().collect();
    let online_hosts = store.hosts.iter().filter(|h| h.online).count().max(1);
    let total_projected_approvals_count = store.total_projected_approval_count();
    let scene_approvals = store.active_scene_approvals();

    let mut ceo_pulse_projects: Vec<CeoPulseProjectView<'_>> = Vec::new();
    let mut ceo_global_active_tasks: Vec<&TaskSnapshot> = Vec::new();
    let mut project_active_tasks: Vec<&TaskSnapshot> = Vec::new();
    let mut project_history_count = 0usize;
    let mut role_tabs: Vec<RoleTabView> = Vec::new();
    let mut drill_task: Option<&TaskSnapshot> = None;
    let mut drill_detail: Option<&TaskDetailView> = None;
    let mut drill_role_label = String::new();
    let mut drill_owner_agent_key: Option<String> = None;
    let mut drill_owner_label = String::new();
    let mut drill_project_id: Option<String> = None;
    let mut drill_project_name = String::new();

    let (header_title, header_subtitle) = match store.scene {
        PrimaryScene::CeoOriginHome => {
            let mut alert_list: Vec<(usize, CeoPulseProjectView<'_>)> = Vec::new();
            let mut live_list: Vec<(usize, CeoPulseProjectView<'_>)> = Vec::new();
            let mut idle_list: Vec<CeoPulseProjectView<'_>> = Vec::new();

            for p in &store.projects {
                let p_active: Vec<&TaskSnapshot> = all_tasks
                    .iter()
                    .copied()
                    .filter(|t| store.task_belongs_to_project(t, &p.id) && is_task_currently_active(t))
                    .collect();
                let attn_count = p_active
                    .iter()
                    .filter(|t| classify_task_timeline_bucket(t) == TaskTimelineBucket::Attention)
                    .count();
                let live_count = p_active
                    .iter()
                    .filter(|t| classify_task_timeline_bucket(t) == TaskTimelineBucket::Active)
                    .count();
                let proj_inbox_ap_count = store.approvals_for_project(&p.id).len();
                let approval_count = attn_count.max(p.alert_count as usize).max(proj_inbox_ap_count);
                let running_count = live_count.max(p.running_count as usize);

                let lead_task = p_active
                    .iter()
                    .copied()
                    .find(|t| classify_task_timeline_bucket(t) == TaskTimelineBucket::Attention)
                    .or_else(|| p_active.iter().copied().find(|t| t.parent_task_id.is_none()))
                    .or_else(|| p_active.first().copied());
                let summary_line = match lead_task {
                    Some(t) if !t.title.trim().is_empty() => t.title.trim().to_string(),
                    _ if approval_count > 0 => format!("原项目有 {approval_count} 项待审批"),
                    _ if running_count > 0 => format!("{running_count} 个任务推进中"),
                    _ => "当前无运行任务".to_string(),
                };

                if approval_count > 0 {
                    alert_list.push((
                        approval_count,
                        CeoPulseProjectView {
                            id: &p.id,
                            name: p.name.clone(),
                            bucket: CeoPulseBucket::Alert,
                            status_text: format!("{approval_count} 待审"),
                            summary_line,
                            running_count,
                            approval_count,
                            active_tasks: p_active,
                        },
                    ));
                } else if running_count > 0 {
                    live_list.push((
                        running_count,
                        CeoPulseProjectView {
                            id: &p.id,
                            name: p.name.clone(),
                            bucket: CeoPulseBucket::Live,
                            status_text: format!("{running_count} 运行中"),
                            summary_line,
                            running_count,
                            approval_count: 0,
                            active_tasks: p_active,
                        },
                    ));
                } else {
                    idle_list.push(CeoPulseProjectView {
                        id: &p.id,
                        name: p.name.clone(),
                        bucket: CeoPulseBucket::Idle,
                        status_text: "空闲".to_string(),
                        summary_line,
                        running_count: 0,
                        approval_count: 0,
                        active_tasks: Vec::new(),
                    });
                }
            }

            alert_list.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
            live_list.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
            let active_projects_count = alert_list.len() + live_list.len();

            ceo_pulse_projects.extend(alert_list.into_iter().map(|(_, v)| v));
            ceo_pulse_projects.extend(live_list.into_iter().map(|(_, v)| v));
            ceo_pulse_projects.extend(idle_list);

            ceo_global_active_tasks = all_tasks
                .iter()
                .copied()
                .filter(|t| {
                    is_task_currently_active(t)
                        && !store
                            .projects
                            .iter()
                            .any(|p| store.task_belongs_to_project(t, &p.id))
                })
                .collect();

            (
                "CEO 全局总控".to_string(),
                format!(
                    "在线主机 {online_hosts} 台 · 活跃项目 {active_projects_count} 个 · 待审投影 {total_projected_approvals_count} 项 · 已收拢历史任务"
                ),
            )
        }
        PrimaryScene::ProjectExplicitSession => {
            let proj = store.active_project();
            let proj_name = store.project_display_name(
                (!store.active_project_id.is_empty()).then_some(store.active_project_id.as_str()),
                Some(store.active_agent_key.as_str()),
            );
            let agents = proj
                .map(|p| p.agents.as_slice())
                .filter(|v| !v.is_empty())
                .unwrap_or(store.global_agents.as_slice());
            let role_label = store.role_display_for_agent(&store.active_agent_key);

            for t in &all_tasks {
                let belongs = if !store.active_project_id.is_empty() {
                    store.task_belongs_to_project(t, &store.active_project_id)
                } else {
                    t.agent_key.as_deref() == Some(store.active_agent_key.as_str())
                };
                if !belongs {
                    continue;
                }
                if is_task_currently_active(t) {
                    project_active_tasks.push(*t);
                } else {
                    project_history_count += 1;
                }
            }

            for ag in agents {
                let has_attn = project_active_tasks.iter().any(|t| {
                    t.agent_key.as_deref() == Some(ag.key.as_str())
                        && classify_task_timeline_bucket(t) == TaskTimelineBucket::Attention
                });
                let has_live = project_active_tasks
                    .iter()
                    .any(|t| t.agent_key.as_deref() == Some(ag.key.as_str()));
                let is_active = ag.key == store.active_agent_key;
                if is_role_always_visible(&ag.role) || is_active || has_live {
                    let dot_cls = if has_attn {
                        Some("alert")
                    } else if has_live {
                        Some("live")
                    } else {
                        None
                    };
                    role_tabs.push(RoleTabView {
                        key: ag.key.clone(),
                        label: clean_role_tab_label(&ag.name, &ag.role),
                        dot_cls,
                        is_active,
                    });
                }
            }

            (
                proj_name,
                format!(
                    "{role_label} · {} · {}",
                    store.provider_model.active_provider, store.provider_model.active_model
                ),
            )
        }
        PrimaryScene::ImplicitReadonlyDrill => {
            let tid = store.active_drill_task_id.as_deref().unwrap_or("subagent");
            drill_task = store.sse_store.get_task(tid);
            drill_detail = store.task_details.get(tid);
            let t_title = drill_detail
                .map(|d| d.title.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| drill_task.map(|t| t.title.as_str()))
                .unwrap_or("任务执行详情");
            drill_owner_agent_key = drill_detail
                .and_then(|d| d.agent_key.as_deref())
                .or_else(|| drill_task.and_then(|t| t.agent_key.as_deref()))
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string);
            drill_project_id = drill_detail
                .and_then(|d| d.project_id.as_deref())
                .or_else(|| drill_task.and_then(|t| t.project_id.as_deref()))
                .filter(|s| !s.trim().is_empty() && *s != "global")
                .map(str::to_string);
            drill_project_name = store.project_display_name(
                drill_project_id.as_deref(),
                drill_owner_agent_key.as_deref(),
            );
            drill_role_label = drill_owner_agent_key
                .as_deref()
                .map(|ak| store.role_display_for_agent(ak))
                .unwrap_or_else(|| "执行任务".to_string());
            drill_owner_label = drill_owner_agent_key
                .as_deref()
                .map(|ak| store.session_display_label(ak))
                .unwrap_or_else(|| "所属会话".to_string());

            (
                format!("任务执行详情与轨迹 · {t_title}"),
                format!("{drill_project_name} · {drill_role_label}"),
            )
        }
    };

    let session_has_live_task = all_tasks.iter().any(|t| {
        t.status.is_live()
            && (t.agent_key.as_deref() == Some(store.active_agent_key.as_str())
                || t.current_owner.as_deref() == Some(store.active_agent_key.as_str()))
    });
    let has_older_chat = store
        .chat_has_more
        .get(&store.active_agent_key)
        .copied()
        .unwrap_or(false);

    let session_active_intakes: Vec<&ActiveIntakeEntry> = store
        .active_intakes
        .iter()
        .filter(|i| {
            i.agent_key == store.active_agent_key
                || (!store.active_project_id.is_empty()
                    && i.project_id.as_deref() == Some(store.active_project_id.as_str()))
                || (store.scene == PrimaryScene::CeoOriginHome && i.agent_key.is_empty())
        })
        .collect();
    let pending_submission = store
        .pending_submission
        .as_ref()
        .filter(|p| p.agent_key == store.active_agent_key);
    let primary_live_id = crate::live_sync::find_primary_live_task_id_for_session(store);
    let primary_live_task = primary_live_id
        .as_deref()
        .and_then(|tid| store.sse_store.get_task(tid));
    let primary_live_telemetry = primary_live_id
        .as_deref()
        .and_then(|tid| store.task_live_telemetry.get(tid));
    let primary_live_detail = primary_live_id
        .as_deref()
        .and_then(|tid| store.task_details.get(tid));

    Ok(StreamCanvasViewModel {
        scene: store.scene,
        daemon_base_url: &store.conn.active_url,
        conn: &store.conn,
        hosts: &store.hosts,
        auth_issue: store.auth_issue,
        active_agent_key: &store.active_agent_key,
        header_title,
        header_subtitle,
        startup_gate_reason: store.startup_gate_reason.as_deref(),
        status_notice: store.remote_flags.status_notice.as_deref(),
        role_tabs,
        session_has_live_task,
        has_older_chat,
        ceo_pulse_projects,
        ceo_global_active_tasks,
        project_active_tasks,
        project_history_count,
        turns,
        folds: &store.folds,
        drill_task_id: store.active_drill_task_id.as_deref(),
        drill_task,
        drill_detail,
        drill_role_label,
        drill_owner_agent_key,
        drill_owner_label,
        drill_project_id,
        drill_project_name,
        live_hydrating: store.live_hydrating,
        total_projected_approvals_count,
        scene_approvals,
        show_scroll_jump_pill: store.scroll_anchor.reading_locked,
        unread_below_count: store.scroll_anchor.unread_below_count,
        session_active_intakes,
        pending_submission,
        queued_prompts: &store.queued_prompt_items,
        primary_live_task,
        primary_live_telemetry,
        primary_live_detail,
    })
}

fn render_ask_user_card(turn_id: &str, ask: &AskUserCard) -> String {
    let tid = escape_html(turn_id);
    if let Some(chosen) = &ask.resolved_choice {
        return format!(
            r#"<div class="ask-user-box" style="margin-top:10px;padding:11px 13px;border-radius:12px;background:#161616;border:1px solid rgba(255,255,255,0.10);">{}<div style="font-size:12.5px;color:#d6d6d6;margin-top:4px;">已确认选择：<strong>{}</strong></div></div>"#,
            render_dot_label(DotSemantic::Normal, "关键决策已拍板", true),
            escape_html(chosen)
        );
    }
    let mut opts = String::new();
    for opt in &ask.options {
        let clean = escape_html(opt);
        opts.push_str(&format!(
            r#"<button type="button" class="mini-pill-action" data-ask-turn="{tid}" data-ask-choice="{clean}" style="background:#222222;color:#ffffff;">{clean}</button>"#
        ));
    }
    format!(
        r#"<div class="ask-user-box" style="margin-top:10px;padding:12px 14px;border-radius:14px;background:#161616;border:1px solid rgba(255,255,255,0.16);"><div style="margin-bottom:6px;">{}</div><div style="font-size:13.5px;color:#ffffff;font-weight:600;margin-bottom:10px;">{}</div><div style="display:flex;flex-wrap:wrap;gap:8px;">{opts}</div></div>"#,
        render_dot_label(DotSemantic::Abnormal, "需要您拍板确认 (ask.user)", true),
        escape_html(&ask.question)
    )
}

fn fmt_compact_tokens_int(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        let tenths = tokens / 100_000;
        format!("{}.{}M tok", tenths / 10, tenths % 10)
    } else if tokens >= 1_000 {
        let tenths = tokens / 100;
        format!("{}.{}K tok", tenths / 10, tenths % 10)
    } else {
        format!("{tokens} tok")
    }
}

fn fmt_cache_pct_int(cached: u64, input: u64) -> Option<String> {
    if input == 0 {
        return None;
    }
    let tenths = cached.saturating_mul(1000) / input;
    let clamped = tenths.min(1000);
    if clamped % 10 == 0 {
        Some(format!("{}%", clamped / 10))
    } else {
        Some(format!("{}.{}%", clamped / 10, clamped % 10))
    }
}

fn intake_stage_label(stage: &str) -> &'static str {
    match stage.trim() {
        "retrying" => "正在重试路由",
        "dispatching" | "executing" => "正在接入执行",
        "queued" => "正在排队等待槽位",
        _ => "正在解析并路由",
    }
}

fn render_live_step_glyph(icon_kind: &str) -> &'static str {
    match icon_kind {
        "terminal" => "›_",
        "file-read" => "▤",
        "file-edit" => "✎",
        "search" => "⌕",
        "thinking" => "◌",
        "status" => "·",
        _ => "◦",
    }
}

fn render_live_turn_block_html(
    task: &TaskSnapshot,
    tele: Option<&TaskLiveTelemetry>,
    detail: Option<&TaskDetailView>,
    folds: &FoldSet,
) -> String {
    let tid = escape_html(&task.task_id);
    let fold_key = format!("live_turn_steps:{}", task.task_id);
    let is_open = folds.is_open(&fold_key);
    let is_running = task.status == ha_types::TaskStatus::Running;
    let is_abnormal = matches!(
        task.status,
        ha_types::TaskStatus::Blocked | ha_types::TaskStatus::Failed
    );

    let started_at = tele
        .map(|t| t.started_at.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| detail.map(|d| d.started_at.as_str()).filter(|s| !s.is_empty()))
        .unwrap_or("");
    let last_activity_at = tele
        .map(|t| t.last_activity_at.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            detail
                .map(|d| d.last_activity_at.as_str())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("");

    let mut meta_parts: Vec<String> = Vec::new();
    if !started_at.is_empty() {
        meta_parts.push(format!(
            r#"<span class="v2-live-meta-item" data-live-started-at="{}" data-live-timer-fmt="zh">处理中…</span>"#,
            escape_html(started_at)
        ));
    }
    if !last_activity_at.is_empty() {
        meta_parts.push(format!(
            r#"<span class="v2-live-meta-item" data-live-activity-at="{}" data-live-activity-prefix="最近活动 ">最近活动 刚刚</span>"#,
            escape_html(last_activity_at)
        ));
    }
    if let Some(t) = tele {
        if t.step_count > 0 {
            meta_parts.push(format!(r#"<span class="v2-live-meta-item">共 {} 步</span>"#, t.step_count));
        }
        if t.model_calls > 0 {
            meta_parts.push(format!(r#"<span class="v2-live-meta-item">调用 {} 次</span>"#, t.model_calls));
        }
        if t.total_tokens > 0 {
            meta_parts.push(format!(
                r#"<span class="v2-live-meta-item">{}</span>"#,
                escape_html(&fmt_compact_tokens_int(t.total_tokens))
            ));
        }
        if let Some(pct) = fmt_cache_pct_int(t.cached_input_tokens, t.input_tokens) {
            meta_parts.push(format!(
                r#"<span class="v2-live-meta-item">缓存 {pct}</span>"#
            ));
        }
        if !t.model.is_empty() {
            meta_parts.push(format!(
                r#"<span class="v2-live-meta-item v2-live-model">{}</span>"#,
                escape_html(&t.model)
            ));
        }
    }

    let headline = detail
        .map(|d| d.latest_headline.as_str())
        .filter(|s| !s.is_empty() && *s != "继续处理任务中")
        .or_else(|| {
            tele.map(|t| t.progress_note.as_str())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            tele.map(|t| t.semantic_stage.as_str())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| task_status_short_label(task));

    let dot_cls = if is_abnormal {
        "v2-live-breathe-dot is-alert"
    } else if is_running {
        "v2-live-breathe-dot"
    } else {
        "v2-live-breathe-dot is-idle"
    };
    let headline_cls = if is_running {
        "v2-live-headline is-active"
    } else {
        "v2-live-headline"
    };
    let chevron = if is_open { "▾" } else { "▸" };

    let mut out = format!(r#"<div class="v2-live-turn-box" data-live-task-id="{tid}">"#);
    if !meta_parts.is_empty() {
        out.push_str(&format!(
            r#"<div class="v2-live-telemetry-row">{}</div>"#,
            meta_parts.join(r#"<span class="v2-live-sep">·</span>"#)
        ));
    }
    out.push_str(&format!(
        r#"<div class="v2-live-head-row"><button type="button" class="v2-live-headline-btn" data-toggle-fold="{}" aria-expanded="{is_open}"><span class="{dot_cls}" aria-hidden="true"></span><span class="{headline_cls}">{}</span><span class="v2-live-chevron" aria-hidden="true">{chevron}</span></button><button type="button" class="v2-live-drill-link" data-drill-task="{tid}">查看轨迹 ›</button></div>"#,
        escape_html(&fold_key),
        escape_html(headline)
    ));

    if let Some(d) = detail {
        if !d.live_prose.trim().is_empty() {
            out.push_str(&format!(
                r#"<div class="v2-live-prose md-prose">{}</div>"#,
                render_safe_markdown_html(&d.live_prose)
            ));
        }
        if !d.live_steps.is_empty() {
            let steps_slice: &[crate::store::LiveJournalStep] = if is_open {
                &d.live_steps
            } else {
                let start = d.live_steps.len().saturating_sub(2);
                &d.live_steps[start..]
            };
            out.push_str(r#"<div class="v2-live-step-list">"#);
            for step in steps_slice {
                let glyph = render_live_step_glyph(&step.icon_kind);
                let st_cls = match step.status.as_str() {
                    "fail" => " is-fail",
                    "running" => " is-running",
                    _ => "",
                };
                let ts_html = if step.ts.is_empty() {
                    String::new()
                } else {
                    format!(r#"<span class="v2-live-step-ts">{}</span>"#, escape_html(&step.ts))
                };
                if step.detail.trim().is_empty() {
                    out.push_str(&format!(
                        r#"<div class="v2-live-step-row{st_cls}"><span class="v2-live-step-glyph" aria-hidden="true">{glyph}</span><span class="v2-live-step-title">{}</span>{ts_html}</div>"#,
                        escape_html(&step.title)
                    ));
                } else {
                    out.push_str(&format!(
                        r#"<details class="v2-live-step-item{st_cls}"><summary class="v2-live-step-row"><span class="v2-live-step-glyph" aria-hidden="true">{glyph}</span><span class="v2-live-step-title">{}</span>{ts_html}</summary><pre class="v2-live-step-detail">{}</pre></details>"#,
                        escape_html(&step.title),
                        escape_html(&step.detail)
                    ));
                }
            }
            out.push_str("</div>");
        }
    }
    out.push_str("</div>");
    out
}

fn render_bottom_live_run_zone(vm: &StreamCanvasViewModel<'_>) -> String {
    let active_tasks: &[&TaskSnapshot] = if vm.scene == PrimaryScene::CeoOriginHome {
        &vm.ceo_global_active_tasks
    } else {
        &vm.project_active_tasks
    };
    let has_content = vm.pending_submission.is_some()
        || !vm.session_active_intakes.is_empty()
        || !vm.queued_prompts.is_empty()
        || !active_tasks.is_empty()
        || vm.primary_live_task.is_some();
    if !has_content {
        return String::new();
    }
    let mut out = String::from(r#"<section class="v2-live-zone" aria-label="实时运行状态">"#);

    if !vm.session_active_intakes.is_empty() {
        for intake in &vm.session_active_intakes {
            let label = intake_stage_label(&intake.stage);
            let attempt_html = if intake.attempt > 1 {
                format!(r#"<span class="v2-live-meta-item">第 {} 次尝试</span>"#, intake.attempt)
            } else {
                String::new()
            };
            let timer_html = if !intake.started_at.is_empty() {
                format!(
                    r#"<span class="v2-live-meta-item" data-live-started-at="{}">0s</span>"#,
                    escape_html(&intake.started_at)
                )
            } else {
                String::new()
            };
            let preview_html = if !intake.preview_text.is_empty() {
                format!(
                    r#"<div class="v2-live-intake-preview">{}</div>"#,
                    escape_html(&intake.preview_text)
                )
            } else {
                String::new()
            };
            let err_html = match &intake.error {
                Some(e) if !e.trim().is_empty() => {
                    format!(r#"<div class="v2-live-intake-err">{}</div>"#, escape_html(e))
                }
                _ => String::new(),
            };
            out.push_str(&format!(
                r#"<div class="v2-live-intake-row" data-intake-id="{}"><div class="v2-live-head-row"><span class="v2-live-head-left"><span class="v2-live-breathe-dot" aria-hidden="true"></span><span class="v2-live-headline is-active">{label}</span>{attempt_html}</span><span class="v2-live-head-right">{timer_html}<button type="button" class="v2-live-stop-link" data-bop="intake:{}:stop">停止</button></span></div>{preview_html}{err_html}</div>"#,
                escape_html(&intake.request_id),
                escape_html(&intake.request_id)
            ));
        }
    } else if let Some(pend) = vm.pending_submission {
        out.push_str(&format!(
            r#"<div class="v2-live-intake-row"><div class="v2-live-head-row"><span class="v2-live-head-left"><span class="v2-live-breathe-dot" aria-hidden="true"></span><span class="v2-live-headline is-active">正在解析并路由</span></span><span class="v2-live-head-right"><button type="button" class="v2-live-stop-link" data-bop="runtime:{}:stop_agent">停止</button></span></div><div class="v2-live-intake-preview">{}</div></div>"#,
            escape_html(vm.active_agent_key),
            escape_html(&pend.text)
        ));
    }

    if !vm.queued_prompts.is_empty() {
        out.push_str(&format!(
            r#"<div class="v2-live-queue-block"><div class="v2-live-head-row"><span class="v2-live-meta-item">待派发排队（{} 条）</span><button type="button" class="v2-live-drill-link" data-ui-act="merge-steer-queue">立即合并/转向 ›</button></div>"#,
            vm.queued_prompts.len()
        ));
        for qp in vm.queued_prompts.iter().take(4) {
            out.push_str(&format!(
                r#"<div class="v2-live-queue-item">{}</div>"#,
                escape_html(&qp.text)
            ));
        }
        out.push_str("</div>");
    }

    if let Some(primary) = vm.primary_live_task {
        out.push_str(&render_live_turn_block_html(
            primary,
            vm.primary_live_telemetry,
            vm.primary_live_detail,
            vm.folds,
        ));
    }

    if vm.scene == PrimaryScene::CeoOriginHome && !vm.ceo_global_active_tasks.is_empty() {
        out.push_str(&render_live_strip_html(
            "全局进行中任务树",
            &vm.ceo_global_active_tasks,
            vm.folds,
        ));
    } else if vm.scene == PrimaryScene::ProjectExplicitSession
        && !vm.project_active_tasks.is_empty()
    {
        out.push_str(&render_live_strip_html(
            "当前进行中任务树",
            &vm.project_active_tasks,
            vm.folds,
        ));
    }

    out.push_str("</section>");
    out
}

fn render_live_strip_html(title: &str, tasks: &[&TaskSnapshot], folds: &FoldSet) -> String {
    if tasks.is_empty() {
        return String::new();
    }
    let has_alert = tasks
        .iter()
        .any(|t| classify_task_timeline_bucket(t) == TaskTimelineBucket::Attention);
    let alert_cls = if has_alert { " is-alert" } else { "" };
    let dot_cls = if has_alert { "alert" } else { "live" };
    let strip_open = !folds.is_open("stream_live_strip");
    let chevron = if strip_open { "收起 ▾" } else { "展开 ▸" };
    let mut html = format!(
        r#"<section class="live-strip{alert_cls}" aria-label="{title}"><button type="button" class="live-strip-head" data-toggle-fold="stream_live_strip" aria-expanded="{strip_open}"><span style="display:inline-flex;align-items:center;gap:7px;font-weight:600;"><span class="dot {dot_cls}"></span><span>{}</span><span style="font-size:11px;color:var(--text-2);font-weight:500;">{}</span></span><span style="font-size:11px;color:var(--text-2);">{chevron}</span></button>"#,
        escape_html(title),
        tasks.len()
    );
    if strip_open {
        let tree = build_task_tree_nodes(tasks);
        html.push_str(&format!(
            r#"<div class="live-strip-body">{}</div>"#,
            render_live_task_tree_html(&tree, false)
        ));
    }
    html.push_str("</section>");
    html
}

fn render_drill_detail_view(vm: &StreamCanvasViewModel<'_>, out: &mut String) {
    let tid_raw = vm.drill_task_id.unwrap_or("");
    let tid_esc = escape_html(tid_raw);
    out.push_str(r#"<div data-drill-view="1">"#);

    if let Some(task) = vm.drill_task {
        let dot_cls = task_dot_css_class(task);
        let status_lbl = task_status_short_label(task);
        out.push_str(&format!(
            r#"<div class="chain-box">{}</div><div class="group-box" style="padding:12px 14px;margin-bottom:10px;"><div style="display:flex;align-items:center;justify-content:space-between;gap:8px;"><span style="display:inline-flex;align-items:center;gap:7px;min-width:0;"><span class="dot {dot_cls}"></span><span class="role-tag">{}</span><strong style="color:#ffffff;font-size:13.5px;">{}</strong></span><span class="node-state">{}</span></div></div>"#,
            render_execution_chain_svg(task, &vm.drill_role_label),
            escape_html(&vm.drill_role_label),
            escape_html(&task.title),
            escape_html(status_lbl),
        ));
        for rcpt in &task.review_receipts {
            out.push_str(&format!(
                r#"<div class="group-box" style="margin-top:10px;padding:12px 14px;"><div style="font-size:12px;color:#a0a0a0;">ReviewReceipt · {}</div><div style="font-size:13.5px;color:#ffffff;margin-top:4px;">{}</div></div>"#,
                escape_html(&rcpt.verdict),
                escape_html(&rcpt.summary)
            ));
        }
    }

    if !tid_raw.is_empty() {
        let is_arch = vm.drill_detail.map(|d| d.archived).or_else(|| vm.drill_task.map(|t| t.archived)).unwrap_or(false);
        let (arch_act, arch_lbl) = if is_arch { ("unarchive", "取消归档") } else { ("archive", "归档任务") };
        let needs_ap = vm.drill_detail.is_some_and(|d| d.pending_approval || d.waiting_question.is_some())
            || vm.drill_task.is_some_and(|t| t.waiting_question.is_some());
        let mut drill_btns = Vec::with_capacity(5);
        if needs_ap {
            drill_btns.push(ChipBtn::task_act("批准放行", "approve", tid_raw, true));
            drill_btns.push(ChipBtn::task_act("驳回请求", "reject", tid_raw, false));
        }
        drill_btns.push(ChipBtn::task_act("发起深度审计 (Auditor)", "audit", tid_raw, false));
        drill_btns.push(ChipBtn::task_act("停滞诊断", "inspect_stall", tid_raw, false));
        drill_btns.push(ChipBtn::task_act(arch_lbl, arch_act, tid_raw, false));
        out.push_str(&render_chip_btn_strip(&drill_btns));
    }

    if let Some(detail) = vm.drill_detail {
        if detail.loading {
            out.push_str(&render_empty_group_notice("正在向守护进程拉取完整任务指令、执行产出与工具轨迹..."));
            return;
        }
        if !detail.directive.trim().is_empty() {
            out.push_str(&render_sec_label("任务原始指令 (Directive)", &detail.status_label));
            out.push_str(&format!(
                r#"<div class="group-box" style="padding:12px 14px;font-size:13.5px;color:#eaeaea;line-height:1.6;">{}</div>"#,
                render_safe_markdown_html(&detail.directive)
            ));
        }
        if let Some(ref err) = detail.error_text {
            out.push_str(&format!(
                r#"<div class="group-box" style="padding:12px 14px;border-color:rgba(239,68,68,0.4);">{}<div style="font-size:13px;color:#ffffff;margin-top:6px;">{}</div></div>"#,
                render_dot_label(DotSemantic::Abnormal, "执行异常详情", true),
                escape_html(err)
            ));
        }
        if let Some(ref wq) = detail.waiting_question {
            let tid_turn = format!("task-{}", detail.task_id);
            let card = AskUserCard {
                question: wq.clone(),
                options: vec!["确认继续".to_string()],
                resolved_choice: None,
            };
            out.push_str(&render_ask_user_card(&tid_turn, &card));
        }
        if !detail.plan_steps.is_empty() {
            out.push_str(&render_sec_label("计划步骤 (Plan)", "Steps"));
            let rows: Vec<PlanarGroupRow> = detail
                .plan_steps
                .iter()
                .map(|(st, step)| {
                    let dot = if st == "completed" || st == "done" {
                        DotSemantic::Normal
                    } else if st == "failed" {
                        DotSemantic::Abnormal
                    } else {
                        DotSemantic::None
                    };
                    PlanarGroupRow::static_kv(step.clone(), st.clone(), dot)
                })
                .collect();
            out.push_str(&render_planar_group_box(&rows));
        }
        if !detail.journal_traces.is_empty() {
            out.push_str(&render_sec_label("工具调用轨迹 (Tool Calls)", "Trace"));
            out.push_str(&render_tool_trace_fold(&format!("drill_trace:{}", detail.task_id), vm.folds, &detail.journal_traces));
        }
        if !detail.output_markdown.trim().is_empty() {
            out.push_str(&render_sec_label("完整执行产出 / 结论 (Output)", "Markdown"));
            out.push_str(&format!(
                r#"<div class="group-box md-prose" style="padding:14px 16px;color:#eaeaea;font-size:14px;line-height:1.68;">{}</div>"#,
                render_safe_markdown_html(&detail.output_markdown)
            ));
        }
        if !detail.changed_files.is_empty() {
            out.push_str(&render_sec_label("变更文件清单", "Files"));
            let rows: Vec<PlanarGroupRow> = detail.changed_files.iter().map(|p| PlanarGroupRow::static_kv(p.clone(), "已修改", DotSemantic::Normal)).collect();
            out.push_str(&render_planar_group_box(&rows));
        }
        if !detail.journal_events.is_empty() {
            out.push_str(&render_sec_label("运行事件时间线 (Journal)", "Timeline"));
            let rows: Vec<PlanarGroupRow> = detail
                .journal_events
                .iter()
                .rev()
                .take(25)
                .map(|(k, sum)| PlanarGroupRow::static_kv(sum.clone(), k.clone(), DotSemantic::None))
                .collect();
            out.push_str(&render_planar_group_box(&rows));
        }
    } else if vm.drill_task.is_none() {
        out.push_str(&format!(
            r#"<div class="group-box" style="padding:14px;color:#a0a0a0;">未找到任务 `{tid_esc}` 的本地快照，可点击右上角刷新同步最新状态。</div>"#
        ));
    }
    out.push_str("</div>");
}

fn emit_stream_html(vm: StreamCanvasViewModel<'_>) -> Result<String, String> {
    let mut out = String::with_capacity(8600);
    out.push_str(r#"<main class="ha-stream-canvas" id="ha-stream-scroll"><div class="stream-inner-wrap" style="max-width:820px;margin:0 auto;">"#);

    match vm.scene {
        PrimaryScene::CeoOriginHome => {
            out.push_str(&format!(
                r#"<header class="scene-head"><div class="scene-title-row"><div class="scene-title">{}</div><button type="button" class="text-link" data-goto-panel="history">任务历史 ›</button></div><div class="scene-sub">{}</div></header>"#,
                escape_html(&vm.header_title),
                escape_html(&vm.header_subtitle),
            ));
        }
        PrimaryScene::ProjectExplicitSession => {
            let mut role_strip_html = String::new();
            if !vm.role_tabs.is_empty() || vm.session_has_live_task {
                role_strip_html.push_str(r#"<div class="role-strip" role="tablist" aria-label="会话角色">"#);
                for tab in &vm.role_tabs {
                    let active_cls = if tab.is_active { " is-active" } else { "" };
                    let dot_html = match tab.dot_cls {
                        Some(dc) => format!(r#"<span class="dot {dc}"></span>"#),
                        None => String::new(),
                    };
                    role_strip_html.push_str(&format!(
                        r#"<button type="button" class="role-tab{active_cls}" data-select-session="{}">{dot_html}<span>{}</span></button>"#,
                        escape_html(&tab.key),
                        escape_html(&tab.label),
                    ));
                }
                if vm.session_has_live_task {
                    role_strip_html.push_str(&format!(
                        r#"<button type="button" class="chip-btn is-danger" data-bop="runtime:{}:stop_agent" style="margin-left:auto;flex-shrink:0;">{}<span>停止</span></button>"#,
                        escape_html(vm.active_agent_key),
                        render_icon_svg(IconId::ToolGuard, 12, DotSemantic::Abnormal)
                    ));
                }
                role_strip_html.push_str("</div>");
            }
            out.push_str(&format!(
                r#"<header class="scene-head"><div class="scene-title-row"><div class="scene-title">{}</div><button type="button" class="text-link" data-goto-panel="board">看板 ›</button></div><div class="scene-sub">{}</div>{role_strip_html}</header>"#,
                escape_html(&vm.header_title),
                escape_html(&vm.header_subtitle),
            ));
        }
        PrimaryScene::ImplicitReadonlyDrill => {
            let owner_lbl = format!("进入所属会话（{}） ↗", vm.drill_owner_label);
            let proj_lbl = format!("进入项目（{}） ↗", vm.drill_project_name);
            let mut nav = vec![ChipBtn::attr("← 返回上一会话", "data-ui-act", "exit-drill", true)];
            if let Some(ref ak) = vm.drill_owner_agent_key {
                nav.push(ChipBtn::attr(&owner_lbl, "data-select-session", ak, false));
            }
            if let Some(ref pid) = vm.drill_project_id {
                nav.push(ChipBtn::attr(&proj_lbl, "data-select-project", pid, false));
            }
            out.push_str(&format!(
                r#"<header class="scene-head"><div class="scene-title-row"><div class="scene-title">{}</div></div><div class="scene-sub">{}</div>{}</header>"#,
                escape_html(&vm.header_title),
                escape_html(&vm.header_subtitle),
                render_chip_btn_strip(&nav),
            ));
        }
    }

    if vm.auth_issue.is_some() {
        out.push_str(&format!(
            r#"<section class="auth-self-heal-inline" style="margin-bottom:14px;">{}</section>"#,
            render_endpoint_account_chip(vm.conn, vm.hosts, vm.auth_issue)
        ));
    }

    if let Some(gate_reason) = vm.startup_gate_reason {
        out.push_str(&format!(
            r#"<div class="group-box" style="margin-bottom:14px;padding:12px 14px;border-color:rgba(239,68,68,0.45);"><div style="margin-bottom:6px;">{}</div><div style="font-size:13px;color:#eaeaea;line-height:1.55;margin-bottom:10px;">{}</div><div style="display:flex;gap:8px;"><button type="button" class="mini-pill-action" data-bop="runtime:global:resolve_startup_gate" data-bop-arg1="true" style="background:#ffffff;color:#000000;font-weight:650;">继续恢复推理</button><button type="button" class="mini-pill-action" data-bop="runtime:global:resolve_startup_gate" data-bop-arg1="false">暂不推理（保持空闲）</button></div></div>"#,
            render_dot_label(DotSemantic::Abnormal, "启动推理门禁（重启风暴保护）", true),
            escape_html(gate_reason)
        ));
    }

    if let Some(notice) = vm.status_notice {
        out.push_str(&format!(
            r#"<div class="context-notice-pill" style="margin-bottom:12px;padding:8px 12px;border-radius:10px;background:#161616;border:1px solid var(--line-1);">{}</div>"#,
            render_dot_label(DotSemantic::Normal, notice, true)
        ));
    }

    if vm.scene == PrimaryScene::ImplicitReadonlyDrill {
        render_drill_detail_view(&vm, &mut out);
    } else {
        if vm.scene == PrimaryScene::CeoOriginHome && !vm.ceo_pulse_projects.is_empty() {
            let pulse_right = if vm.total_projected_approvals_count > 0 {
                format!(
                    r#"<button type="button" class="text-link" data-route="nav.ceo_pulse">待审投影 {} 项 ›</button>"#,
                    vm.total_projected_approvals_count
                )
            } else {
                r#"<button type="button" class="text-link" data-goto-panel="board">看板 ›</button>"#
                    .to_string()
            };
            out.push_str(&format!(
                r#"<section class="tree-block" aria-label="项目实时态势"><div class="section-head"><span class="section-head-title">项目实时态势</span>{pulse_right}</div>"#
            ));
            let mut active_projects: Vec<&CeoPulseProjectView<'_>> = Vec::new();
            let mut idle_projects: Vec<&CeoPulseProjectView<'_>> = Vec::new();
            for p in &vm.ceo_pulse_projects {
                match p.bucket {
                    CeoPulseBucket::Alert | CeoPulseBucket::Live => active_projects.push(p),
                    CeoPulseBucket::Idle => idle_projects.push(p),
                }
            }

            if !active_projects.is_empty() {
                let mut expanded_proj: Option<&CeoPulseProjectView<'_>> = None;
                out.push_str(r#"<div class="ceo-tile-grid">"#);
                for p in &active_projects {
                    let is_alert = p.bucket == CeoPulseBucket::Alert;
                    let tile_key = format!("ceo_proj_tile:{}", p.id);
                    let is_open = vm.folds.is_open(&tile_key);
                    if is_open {
                        expanded_proj = Some(*p);
                    }
                    let state_cls = if is_alert { "is-alert" } else { "is-live" };
                    let expanded_cls = if is_open { " is-expanded" } else { "" };
                    let dot_cls = if is_alert { "alert" } else { "live" };
                    let chevron = if is_open { "收起 ▴" } else { "展开 ▾" };
                    let mut badges = String::new();
                    if p.approval_count > 0 {
                        badges.push_str(&format!(
                            r#"<span class="ceo-tile-pill is-alert">{} 待审</span>"#,
                            p.approval_count
                        ));
                    }
                    if p.running_count > 0 {
                        badges.push_str(&format!(
                            r#"<span class="ceo-tile-pill is-live">{} 运行</span>"#,
                            p.running_count
                        ));
                    }
                    out.push_str(&format!(
                        r#"<button type="button" class="ceo-proj-tile {state_cls}{expanded_cls}" data-toggle-fold="{}" aria-expanded="{is_open}"><span class="ceo-tile-head"><span class="dot {dot_cls}"></span><span class="ceo-tile-name">{}</span></span><span class="ceo-tile-summary">{}</span><span class="ceo-tile-foot"><span class="ceo-tile-pills">{badges}</span><span class="ceo-tile-caret">{chevron}</span></span></button>"#,
                        escape_html(&tile_key),
                        escape_html(&p.name),
                        escape_html(&p.summary_line),
                    ));
                }
                out.push_str("</div>");

                if let Some(ep) = expanded_proj {
                    let is_alert = ep.bucket == CeoPulseBucket::Alert;
                    let dot_cls = if is_alert { "alert" } else { "live" };
                    let tile_key = format!("ceo_proj_tile:{}", ep.id);
                    out.push_str(&format!(
                        r#"<div class="ceo-tile-drawer" data-expanded-project="{}"><div class="ceo-tile-drawer-head"><span class="pulse-proj-name"><span class="dot {dot_cls}"></span><span>{}</span><span class="node-state">{}</span></span><span class="ceo-tile-drawer-actions"><button type="button" class="text-link" data-select-project="{}">进入原项目 ›</button><button type="button" class="text-link-mini" data-toggle-fold="{}">收起</button></span></div>"#,
                        escape_html(ep.id),
                        escape_html(&ep.name),
                        escape_html(&ep.status_text),
                        escape_html(ep.id),
                        escape_html(&tile_key),
                    ));
                    if ep.approval_count > 0 {
                        out.push_str(&format!(
                            r#"<div class="ceo-tile-approval-proj"><span><span class="dot alert"></span> 原项目有 {} 项待审批（归属该项目，CEO 仅做投影）</span><button type="button" class="text-link" data-select-project="{}">前往原项目审批 ›</button></div>"#,
                            ep.approval_count,
                            escape_html(ep.id),
                        ));
                    }
                    if !ep.active_tasks.is_empty() {
                        let tree = build_task_tree_nodes(&ep.active_tasks);
                        out.push_str(&render_live_task_tree_html(&tree, false));
                    } else {
                        out.push_str(
                            r#"<div class="ceo-tile-empty">暂无实时运行任务树，点击右上角进入原项目查看</div>"#,
                        );
                    }
                    out.push_str("</div>");
                }
            }

            if !idle_projects.is_empty() {
                let idle_open = vm.folds.is_open("ceo_idle_projects");
                out.push_str(&render_fold_trigger("ceo_idle_projects", &format!("空闲项目（{} 个）", idle_projects.len()), idle_open));
                if idle_open {
                    out.push_str(r#"<div class="tree-children">"#);
                    for p in idle_projects {
                        out.push_str(&format!(
                            r#"<div class="tree-branch edge-done"><button type="button" class="node-row" data-select-project="{}"><span class="node-main"><span class="dot idle"></span><span class="node-title is-done">{}</span></span><span class="node-state">进入 ›</span></button></div>"#,
                            escape_html(p.id),
                            escape_html(&p.name),
                        ));
                    }
                    out.push_str("</div>");
                }
            }
            out.push_str("</section>");
        }

        if vm.has_older_chat {
            out.push_str(&format!(
                r#"<div style="display:flex;justify-content:center;margin-bottom:14px;">{}</div>"#,
                render_chip_btn(&ChipBtn::attr("↑ 加载更早历史对话", "data-ui-act", "load-older-chat", false))
            ));
        }

        if vm.turns.is_empty() {
            out.push_str(&render_empty_group_notice(if vm.live_hydrating {
                "正在从守护进程加载真实会话历史..."
            } else {
                "当前会话暂无对话消息 · 在下方输入框发送指令即可直接与守护进程交互"
            }));
        }

        for turn in vm.turns {
            let tid = escape_html(&turn.turn_id);
            out.push_str(&format!(
                r#"<article class="stream-turn-block" data-turn-id="{tid}" style="margin-bottom:20px;"><div class="user-bubble-row" style="display:flex;justify-content:flex-end;margin-bottom:10px;"><div class="user-bubble" style="background:#1c1c1c;color:#ffffff;padding:10px 14px;border-radius:18px;max-width:86%;font-size:14px;line-height:1.5;">{}</div></div>"#,
                escape_html(&turn.user_prompt)
            ));

            let fold_key = format!("trace:{}", turn.turn_id);
            out.push_str(&render_tool_trace_fold(&fold_key, vm.folds, &turn.tool_traces));

            if !turn.assistant_markdown.trim().is_empty() {
                out.push_str(&format!(
                    r#"<div class="ai-borderless-prose md-prose" style="margin-top:10px;color:#eaeaea;font-size:14px;line-height:1.65;">{}</div>"#,
                    render_safe_markdown_html(&turn.assistant_markdown)
                ));
            }

            if !turn.deliverables.is_empty() {
                out.push_str(&format!(
                    r#"<div class="turn-deliverable-zone" style="margin-top:10px;">{}</div>"#,
                    render_present_deck_html(vm.daemon_base_url, &turn.deliverables)
                ));
            }

            if let Some(ask) = &turn.pending_ask {
                out.push_str(&render_ask_user_card(&turn.turn_id, ask));
            }

            let fork_btn = match turn.seq {
                Some(seq) => format!(
                    r#"<button type="button" class="text-link-mini" data-bop="agent:{}:session_fork" data-bop-arg1="{seq}"><span>从此轮分叉</span></button>"#,
                    escape_html(vm.active_agent_key)
                ),
                None => String::new(),
            };

            out.push_str(&format!(
                r#"<div class="turn-micro-actions" style="display:flex;gap:12px;margin-top:8px;"><button type="button" class="text-link-mini" data-rerun-turn="{tid}">{}<span>从此轮重跑</span></button>{fork_btn}<button type="button" class="text-link-mini" data-copy-turn="{tid}">{}<span>复制结论</span></button></div></article>"#,
                render_icon_svg(IconId::ActRerun, 13, DotSemantic::None),
                render_icon_svg(IconId::ActCopy, 13, DotSemantic::None),
            ));
        }

        if !vm.scene_approvals.is_empty() {
            let heading = if vm.scene == PrimaryScene::ProjectExplicitSession {
                "当前项目待人工审批"
            } else {
                "CEO 发起的待人工审批"
            };
            let right_lbl = render_dot_label(
                DotSemantic::Abnormal,
                &format!("{} 项待裁决", vm.scene_approvals.len()),
                true,
            );
            out.push_str(&format!(
                r#"<section id="ha-inline-scene-approvals" aria-label="{heading}" style="margin:12px 0 14px;display:flex;flex-direction:column;gap:10px;">{}"#,
                render_sec_label_raw(heading, &right_lbl)
            ));
            for ap in &vm.scene_approvals {
                let tid_esc = escape_html(&ap.id);
                let ticket_esc = escape_html(&ap.ticket_id);
                let tag_esc = escape_html(&ap.kind_tag);
                let hint_esc = escape_html(&ap.reviewer_hint);
                let title_esc = escape_html(&ap.title);
                let reason_text = if ap.reason.trim().is_empty() {
                    &ap.title
                } else {
                    &ap.reason
                };
                let reason_esc = escape_html(reason_text);
                let reason_block = if reason_text.trim() != ap.title.trim() {
                    format!(
                        r#"<div style="font-size:12.5px;color:#d6d6d6;line-height:1.55;white-space:pre-wrap;margin-top:6px;">{reason_esc}</div>"#
                    )
                } else {
                    String::new()
                };
                let mut opts_html = String::new();
                for opt in &ap.options {
                    let opt_esc = escape_html(opt);
                    opts_html.push_str(&format!(
                        r#"<button type="button" class="mini-pill-action" data-bop="task:{tid_esc}:approve" data-bop-arg1="{opt_esc}" style="background:#222222;color:#ffffff;border:1px solid rgba(255,255,255,0.16);">{opt_esc}</button>"#
                    ));
                }
                let opts_row = if opts_html.is_empty() {
                    String::new()
                } else {
                    format!(
                        r#"<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;">{opts_html}</div>"#
                    )
                };
                let approve_btn = render_chip_btn(&ChipBtn::task_act("批准放行", "approve", &ap.id, true));
                let reject_btn = render_chip_btn(&ChipBtn::task_act("驳回", "reject", &ap.id, false));
                out.push_str(&format!(
                    r#"<article class="group-box" data-inline-approval-task="{tid_esc}" style="padding:12px 14px;border:1px solid rgba(255,255,255,0.14);background:#121212;"><div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;font-size:11.5px;color:#a0a0a0;"><span style="display:inline-flex;align-items:center;gap:6px;"><span class="status-micro-dot is-abnormal"></span><span style="color:#ffffff;font-weight:600;">{tag_esc}</span><span>{hint_esc}</span></span><span>{ticket_esc}</span></div><div style="font-size:13.5px;color:#ffffff;font-weight:600;margin-top:6px;">{title_esc}</div>{reason_block}{opts_row}<div style="display:flex;align-items:center;flex-wrap:wrap;gap:8px;margin-top:10px;">{approve_btn}{reject_btn}<button type="button" class="text-link-mini" data-drill-task="{tid_esc}">查看任务详情 ›</button></div></article>"#
                ));
            }
            out.push_str("</section>");
        }

        out.push_str(&render_bottom_live_run_zone(&vm));

        if vm.scene == PrimaryScene::ProjectExplicitSession && vm.project_history_count > 0 {
            out.push_str(&render_history_footer_link(&format!("已完成任务已收拢（{} 项）", vm.project_history_count)));
        }
    }

    let jump_cls = if vm.show_scroll_jump_pill {
        "scroll-jump-pill is-visible"
    } else {
        "scroll-jump-pill"
    };
    let unread_suffix = if vm.unread_below_count > 0 {
        format!(" ({} 条新进展)", vm.unread_below_count)
    } else {
        String::new()
    };
    out.push_str(&format!(
        r#"<button type="button" id="ha-scroll-jump-pill" class="{jump_cls}" data-ui-act="jump-bottom">↓ 回到底部{}</button></div></main>"#,
        escape_html(&unread_suffix)
    ));
    Ok(out)
}

#[derive(Clone, Copy)]
pub struct BorderlessStreamCircuitReq<'a>(pub &'a UiV2AppStore);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for BorderlessStreamCircuitReq<'a> {
    type Output = StreamCanvasViewModel<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        project_stream_vm(req.0)
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for StreamCanvasViewModel<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, vm: Self) -> Result<String, String> {
        emit_stream_html(vm)
    }
}

#[compile_chips(typed)]
pub fn ui_v2_borderless_stream_circuit<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, BorderlessStreamCircuitReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2BorderlessStreamCircuit",
        "ui_v2_store_ref",
        "borderless_stream_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "ui_v2_store_ref",
                "stream_canvas_vm",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "stream_canvas_vm",
                "borderless_stream_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
    )
}

pub fn render_borderless_stream_chip(store: &UiV2AppStore) -> Result<String, String> {
    ui_v2_borderless_stream_circuit()
        .run(&UI_V2_CHIP_POLICY_TABLE, BorderlessStreamCircuitReq(store))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::UiV2Action;

    #[test]
    fn renders_ceo_home_project_explicit_deliverables_and_task_drill_navigation() {
        let mut store = UiV2AppStore::new(392);
        let ceo_html = render_borderless_stream_chip(&store).unwrap();
        assert!(ceo_html.contains("CEO 全局总控"));
        assert!(!ceo_html.contains("(global:ceo)"));
        assert!(ceo_html.contains("项目实时态势"));
        assert!(ceo_html.contains("跨机项目实时脉冲"));
        assert!(ceo_html.contains(r#"data-toggle-fold="ceo_proj_tile:humanagent""#));
        assert!(ceo_html.contains(r#"data-goto-panel="history""#));
        store
            .apply_action(UiV2Action::ToggleFold {
                fold_key: "ceo_proj_tile:humanagent".into(),
            })
            .unwrap();
        let ceo_expanded = render_borderless_stream_chip(&store).unwrap();
        assert!(ceo_expanded.contains(r#"data-select-project="humanagent""#));

        store
            .apply_action(UiV2Action::SelectProject {
                project_id: "humanagent".into(),
            })
            .unwrap();
        let proj_html = render_borderless_stream_chip(&store).unwrap();
        assert!(proj_html.contains("看板"));
        assert!(proj_html.contains("当前进行中任务树"));
        assert!(proj_html.contains("ask.user"));
        assert!(proj_html.contains("Worker"));
        assert!(!proj_html.contains("[Worker]"));
        assert!(!proj_html.contains("(explicit)"));

        store
            .apply_action(UiV2Action::DrillTask {
                task_id: "task-reviewer-gate".into(),
            })
            .unwrap();
        let drill_html = render_borderless_stream_chip(&store).unwrap();
        assert!(drill_html.contains("任务执行详情与轨迹"));
        assert!(drill_html.contains("<svg") && drill_html.contains(r#"aria-label="任务执行链路图""#));
        assert!(drill_html.contains("发起深度审计"));
        assert!(drill_html.contains("ReviewReceipt"));
        assert!(drill_html.contains("返回上一会话"));
        assert!(!drill_html.contains("3b82f6"));
    }
}
