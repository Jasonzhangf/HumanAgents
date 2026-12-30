//! Tier-2 Composite Surface Chip `C3 BorderlessStreamChip` (`O12 UiCircuit2 + MC01 + MC02 + MC05 + MC06 + MC07 + O08 + O10`).
//!
//! Renders the pure `var(--bg)` borderless center conversation canvas across all 3 `PrimaryScene`s,
//! including Startup Inference Gate resolution, Older Chat History pagination, Session Fork/Rerun/Stop,
//! and full Task Detail + Auditor/Stall/Approval actions.

// @chip:circuit-pure

use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use crate::icons::{render_icon_svg, resolve_task_cartoon_role_rule, DotSemantic, IconId};
use crate::micro_chips::{
    render_chip_btn, render_chip_btn_strip, render_dot_label, render_empty_group_notice,
    render_execution_chain_svg,
    render_history_task_tree_item_html, render_planar_group_box,
    render_present_deck_html, render_sec_label, render_sec_label_raw, render_tool_trace_fold,
    ChipBtn, PlanarGroupRow,
};
use crate::ops::{
    build_task_tree_nodes, escape_html, is_role_always_visible, is_task_currently_active,
    is_task_runtime_actively_working, is_task_runtime_online, render_inline_image_card_html, render_safe_markdown_html,
    resolve_role_display_label, resolve_task_role_badge, task_dot_css_class, task_effective_dot_css_class,
    task_effective_status_short_label, task_status_short_label, ui_l0_dom_projection,
    ui_l0_view_guard, ui_task_needs_human_attention, FoldSet,
    PrimaryScene, SseDeltaStore, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use pipeline_runtime::operators::fsm::TransitionRow;
use pipeline_runtime::operators::mux;
use pipeline_runtime::ontology::{CompositeChip, Effect};
use crate::store::{
    ActiveIntakeEntry, ApprovalInboxItem, AskUserCard, ConversationTurnEntry,
    PendingSubmissionEntry, QueuedPromptEntry, TaskDetailView, TaskLiveTelemetry, UiV2AppStore,
};
use ha_types::TaskSnapshot;

pub struct RoleTabView {
    pub key: String,
    pub label: String,
    pub dot_cls: Option<&'static str>,
    pub is_active: bool,
}

pub struct StreamCanvasViewModel<'a> {
    pub scene: PrimaryScene,
    pub now_ms: i64,
    pub daemon_base_url: &'a str,
    pub active_agent_key: &'a str,
    pub active_session_id: &'a str,
    pub active_tech_master_mode: bool,
    pub session_strip_visible: bool,
    pub session_strip_is_ceo: bool,
    pub session_strip_items: Vec<crate::store::ChatSessionSummary>,
    pub session_filter_query: &'a str,
    pub session_subview: &'a str,
    pub active_worker_focus: &'a str,
    pub session_worker_tasks: Vec<&'a TaskSnapshot>,
    pub board_notes_count: usize,
    pub embedded_board_html: String,
    pub header_title: String,
    pub header_subtitle: String,
    pub startup_gate_reason: Option<&'a str>,
    pub status_notice: Option<&'a str>,
    pub status_error_notice: Option<&'a str>,
    pub role_tabs: Vec<RoleTabView>,
    pub session_has_live_task: bool,
    pub has_older_chat: bool,
    pub ceo_global_active_tasks: Vec<&'a TaskSnapshot>,
    pub project_active_tasks: Vec<&'a TaskSnapshot>,
    pub project_history_tasks: Vec<&'a TaskSnapshot>,
    pub project_history_count: usize,
    pub turns: &'a [ConversationTurnEntry],
    pub selected_turn_id: Option<&'a str>,
    pub editing_turn_id: Option<&'a str>,
    pub editing_turn_draft: &'a str,
    pub more_menu_turn_id: Option<&'a str>,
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
    pub active_chat_loading: bool,
    pub active_chat_error: Option<&'a str>,
    pub scene_approvals: Vec<ApprovalInboxItem>,
    pub turn_user_images: &'a std::collections::BTreeMap<String, Vec<String>>,
    pub approval_audit_advice: &'a std::collections::BTreeMap<String, crate::store::ApprovalAuditAdvice>,
    pub approval_extra_meta: &'a std::collections::BTreeMap<String, crate::store::ApprovalExtraMeta>,
    pub approval_multi_selected: &'a std::collections::BTreeMap<String, Vec<String>>,
    pub sse_store: &'a SseDeltaStore,
    pub show_scroll_jump_pill: bool,
    pub unread_below_count: u32,
    pub session_active_intakes: Vec<&'a ActiveIntakeEntry>,
    pub pending_submission: Option<&'a PendingSubmissionEntry>,
    pub queued_prompts: &'a [QueuedPromptEntry],
    pub task_runtime_status: &'a std::collections::BTreeMap<String, ha_types::AgentRuntimeStatus>,
    pub working_task_ids: std::collections::BTreeSet<String>,
    pub task_live_telemetry: &'a std::collections::BTreeMap<String, TaskLiveTelemetry>,
    pub task_details: &'a std::collections::BTreeMap<String, TaskDetailView>,
    pub task_live_reasoning_stream: &'a std::collections::BTreeMap<String, String>,
    pub task_anomalies: &'a std::collections::BTreeMap<String, String>,
    pub is_disconnected: bool,
}

fn clean_role_tab_label(raw_name: &str, raw_role: &str) -> String {
    let name = raw_name.trim();
    let clean = !name.is_empty() && !name.contains(':') && !name.starts_with("proj-");
    mux::mux2_owned(
        clean,
        name.to_string(),
        resolve_role_display_label(raw_role).to_string(),
    )
}

struct StreamSceneProjection<'a> {
    header_title: String,
    header_subtitle: String,
    ceo_global_active_tasks: Vec<&'a TaskSnapshot>,
    project_active_tasks: Vec<&'a TaskSnapshot>,
    project_history_tasks: Vec<&'a TaskSnapshot>,
    project_history_count: usize,
    role_tabs: Vec<RoleTabView>,
    drill_task: Option<&'a TaskSnapshot>,
    drill_detail: Option<&'a TaskDetailView>,
    drill_role_label: String,
    drill_owner_agent_key: Option<String>,
    drill_owner_label: String,
    drill_project_id: Option<String>,
    drill_project_name: String,
}

fn project_ceo_scene<'a>(
    store: &'a UiV2AppStore,
    all_tasks: &[&'a TaskSnapshot],
) -> StreamSceneProjection<'a> {
    let model_or_provider = mux::mux2(
        store.provider_model.active_model.trim().is_empty(),
        store.provider_model.active_provider.as_str(),
        store.provider_model.active_model.as_str(),
    );
    let sub_prefix = mux::mux2(
        store.is_tech_master_mode_active(),
        "CEO · 技术大师",
        "CEO 独立会话",
    );
    StreamSceneProjection {
        header_title: "CEO 全局总控".to_string(),
        header_subtitle: format!("{sub_prefix} · {model_or_provider}"),
        ceo_global_active_tasks: all_tasks
            .iter()
            .copied()
            .filter(|t| {
                is_task_currently_active(t) && store.task_belongs_to_active_session_lane(t)
            })
            .collect(),
        project_active_tasks: Vec::new(),
        project_history_tasks: Vec::new(),
        project_history_count: 0,
        role_tabs: Vec::new(),
        drill_task: None,
        drill_detail: None,
        drill_role_label: String::new(),
        drill_owner_agent_key: None,
        drill_owner_label: String::new(),
        drill_project_id: None,
        drill_project_name: String::new(),
    }
}

fn project_project_scene<'a>(
    store: &'a UiV2AppStore,
    all_tasks: &[&'a TaskSnapshot],
) -> StreamSceneProjection<'a> {
    let proj = store.active_project();
    let proj_name = store.project_display_name(
        (!store.active_project_id.is_empty()).then_some(store.active_project_id.as_str()),
        Some(store.active_agent_key.as_str()),
    );
    let agents = proj
        .map(|p| p.agents.as_slice())
        .filter(|v| !v.is_empty())
        .unwrap_or(store.global_agents.as_slice());
    let role_label = mux::mux2_lazy(
        store.is_tech_master_mode_active(),
        (),
        |_| "技术大师".to_string(),
        |_| store.role_display_for_agent(&store.active_agent_key),
    );

    let proj_all_active: Vec<&TaskSnapshot> = all_tasks
        .iter()
        .copied()
        .filter(|t| {
            let belongs_proj = mux::mux2_lazy(
                store.active_project_id.is_empty(),
                *t,
                |_| t.agent_key.as_deref() == Some(store.active_agent_key.as_str()),
                |t| store.task_belongs_to_project(t, &store.active_project_id),
            );
            belongs_proj && is_task_currently_active(t)
        })
        .collect();
    let lane_tasks: Vec<&TaskSnapshot> = all_tasks
        .iter()
        .copied()
        .filter(|t| store.task_belongs_to_active_session_lane(t))
        .collect();
    let project_active_tasks: Vec<&TaskSnapshot> = lane_tasks
        .iter()
        .copied()
        .filter(|t| is_task_currently_active(t))
        .collect();
    let project_history_tasks: Vec<&TaskSnapshot> = lane_tasks
        .iter()
        .copied()
        .filter(|t| !is_task_currently_active(t))
        .collect();
    let project_history_count = project_history_tasks.len();

    let role_tabs: Vec<RoleTabView> = agents
        .iter()
        .filter_map(|ag| {
            let has_attn = proj_all_active.iter().any(|t| {
                t.agent_key.as_deref() == Some(ag.key.as_str())
                    && ui_task_needs_human_attention(t)
            });
            let has_any_active = proj_all_active
                .iter()
                .any(|t| t.agent_key.as_deref() == Some(ag.key.as_str()));
            let has_working = proj_all_active.iter().any(|t| {
                t.agent_key.as_deref() == Some(ag.key.as_str())
                    && store.is_task_actually_working(t)
            });
            let is_active = ag.key == store.active_agent_key;
            let keep = is_role_always_visible(&ag.role) || is_active || has_any_active;
            keep.then(|| RoleTabView {
                key: ag.key.clone(),
                label: clean_role_tab_label(&ag.name, &ag.role),
                dot_cls: mux::mux2(
                    has_attn,
                    Some("alert"),
                    mux::mux2(has_working, Some("live"), None),
                ),
                is_active,
            })
        })
        .collect();

    let model_or_provider = mux::mux2(
        store.provider_model.active_model.trim().is_empty(),
        store.provider_model.active_provider.as_str(),
        store.provider_model.active_model.as_str(),
    );
    StreamSceneProjection {
        header_title: proj_name,
        header_subtitle: format!("{role_label} · {model_or_provider}"),
        ceo_global_active_tasks: Vec::new(),
        project_active_tasks,
        project_history_tasks,
        project_history_count,
        role_tabs,
        drill_task: None,
        drill_detail: None,
        drill_role_label: String::new(),
        drill_owner_agent_key: None,
        drill_owner_label: String::new(),
        drill_project_id: None,
        drill_project_name: String::new(),
    }
}

fn project_drill_scene<'a>(store: &'a UiV2AppStore) -> StreamSceneProjection<'a> {
    let tid = store.active_drill_task_id.as_deref().unwrap_or("subagent");
    let drill_task = store.sse_store.get_task(tid);
    let drill_detail = store.task_details.get(tid);
    let t_title = drill_detail
        .map(|d| d.title.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| drill_task.map(|t| t.title.as_str()))
        .unwrap_or("任务执行详情");
    let drill_owner_agent_key = drill_detail
        .and_then(|d| d.agent_key.as_deref())
        .or_else(|| drill_task.and_then(|t| t.agent_key.as_deref()))
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);
    let drill_project_id = drill_detail
        .and_then(|d| d.project_id.as_deref())
        .or_else(|| drill_task.and_then(|t| t.project_id.as_deref()))
        .filter(|s| !s.trim().is_empty() && *s != "global")
        .map(str::to_string);
    let drill_project_name = store.project_display_name(
        drill_project_id.as_deref(),
        drill_owner_agent_key.as_deref(),
    );
    let drill_role_label = drill_owner_agent_key
        .as_deref()
        .map(|ak| store.role_display_for_agent(ak))
        .unwrap_or_else(|| "执行任务".to_string());
    let drill_owner_label = drill_owner_agent_key
        .as_deref()
        .map(|ak| store.session_display_label(ak))
        .unwrap_or_else(|| "所属会话".to_string());
    StreamSceneProjection {
        header_title: format!("任务执行详情与轨迹 · {t_title}"),
        header_subtitle: format!("{drill_project_name} · {drill_role_label}"),
        ceo_global_active_tasks: Vec::new(),
        project_active_tasks: Vec::new(),
        project_history_tasks: Vec::new(),
        project_history_count: 0,
        role_tabs: Vec::new(),
        drill_task,
        drill_detail,
        drill_role_label,
        drill_owner_agent_key,
        drill_owner_label,
        drill_project_id,
        drill_project_name,
    }
}

fn project_stream_vm(store: &UiV2AppStore) -> Result<StreamCanvasViewModel<'_>, String> {
    let turns = store.turns_for_active_session();
    let all_tasks: Vec<&TaskSnapshot> = store
        .sse_store
        .tasks()
        .values()
        .filter(|t| !t.archived)
        .collect();
    let scene_approvals = store.active_scene_approvals();

    let scene_proj = mux::priority_mux_lazy(
        (store.scene, store, all_tasks.as_slice()),
        [
            (store.scene == PrimaryScene::CeoOriginHome, |(_, store, tasks)| {
                project_ceo_scene(store, tasks)
            }),
            (
                store.scene == PrimaryScene::ProjectExplicitSession,
                |(_, store, tasks)| project_project_scene(store, tasks),
            ),
        ],
        |(_, store, _)| project_drill_scene(store),
    );
    let StreamSceneProjection {
        header_title,
        header_subtitle,
        ceo_global_active_tasks,
        project_active_tasks,
        project_history_tasks,
        project_history_count,
        role_tabs,
        drill_task,
        drill_detail,
        drill_role_label,
        drill_owner_agent_key,
        drill_owner_label,
        drill_project_id,
        drill_project_name,
    } = scene_proj;

    let session_has_live_task =
        store.session_has_live_execution(&store.active_agent_key, &store.active_session_id);
    let active_slot_key = store.active_session_slot_key();
    let has_older_chat = store
        .chat_has_more
        .get(&active_slot_key)
        .copied()
        .unwrap_or(false);
    let session_strip_is_ceo = store.is_ceo_agent_key(&store.active_agent_key);
    let session_strip_visible = store.scene != PrimaryScene::ImplicitReadonlyDrill
        && (session_strip_is_ceo || store.is_multi_session_agent_key(&store.active_agent_key));
    let session_strip_items = mux::mux2_lazy(
        session_strip_visible,
        store,
        |store| {
            store
                .sessions_for_agent(&store.active_agent_key)
                .into_iter()
                .map(|mut s| {
                    let workers = mux::mux2(
                        session_strip_is_ceo,
                        0,
                        store.count_working_workers_for_session(
                            &store.active_project_id,
                            &store.active_agent_key,
                            &s.session_id,
                        ),
                    );
                    s.has_live_task = (!store.live_tasks_hydrated && s.has_live_task)
                        || store.session_has_live_execution(&store.active_agent_key, &s.session_id)
                        || workers > 0;
                    s
                })
                .collect()
        },
        |_| Vec::new(),
    );

    let session_active_intakes: Vec<&ActiveIntakeEntry> = store
        .active_intakes
        .iter()
        .filter(|i| store.intake_belongs_to_active_session(i))
        .collect();
    let pending_submission = store.pending_submission_for_active_session();

    let working_task_ids = crate::ops::build_global_workers_distribution(store).working_task_ids;

    Ok(StreamCanvasViewModel {
        scene: store.scene,
        now_ms: store.boot_now_ms,
        daemon_base_url: &store.conn.active_url,
        active_agent_key: &store.active_agent_key,
        active_session_id: &store.active_session_id,
        active_tech_master_mode: store.is_tech_master_mode_active(),
        session_strip_visible,
        session_strip_is_ceo,
        session_strip_items,
        session_filter_query: &store.session_filter_query,
        session_subview: &store.session_subview,
        active_worker_focus: &store.active_worker_focus,
        session_worker_tasks: {
            let mut lane_tasks: Vec<&TaskSnapshot> = all_tasks
                .iter()
                .copied()
                .filter(|t| store.task_belongs_to_active_session_lane(t))
                .collect();
            lane_tasks.sort_by_key(|t| (!t.status.is_live(), !is_task_currently_active(t), t.task_id.clone()));
            lane_tasks.truncate(48);
            lane_tasks
        },
        board_notes_count: all_tasks
            .iter()
            .copied()
            .filter(|t| {
                let in_scope = mux::mux2(
                    store.scene == PrimaryScene::CeoOriginHome || store.active_project_id.is_empty(),
                    true,
                    store.task_belongs_to_project(t, &store.active_project_id),
                );
                in_scope && store.is_task_online(t)
            })
            .count(),
        embedded_board_html: mux::mux2_lazy(
            store.session_subview == "board",
            store,
            |s| crate::chips::project_global_panels_chip::render_embedded_board_panel(s),
            |_| String::new(),
        ),
        header_title,
        header_subtitle,
        startup_gate_reason: store.startup_gate_reason.as_deref(),
        status_notice: store.remote_flags.status_notice.as_deref(),
        status_error_notice: store.remote_flags.status_error_notice.as_deref(),
        role_tabs,
        session_has_live_task,
        has_older_chat,
        ceo_global_active_tasks,
        project_active_tasks,
        project_history_tasks,
        project_history_count,
        turns,
        selected_turn_id: store.selected_turn_id.as_deref(),
        editing_turn_id: store.editing_turn_id.as_deref(),
        editing_turn_draft: &store.editing_turn_draft,
        more_menu_turn_id: store.more_menu_turn_id.as_deref(),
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
        active_chat_loading: store.is_active_chat_loading(),
        active_chat_error: store.active_chat_error(),
        scene_approvals,
        turn_user_images: &store.turn_user_images,
        approval_audit_advice: &store.approval_audit_advice,
        approval_extra_meta: &store.approval_extra_meta,
        approval_multi_selected: &store.approval_multi_selected,
        sse_store: &store.sse_store,
        show_scroll_jump_pill: store.scroll_anchor.reading_locked,
        unread_below_count: store.scroll_anchor.unread_below_count,
        session_active_intakes,
        pending_submission,
        queued_prompts: &store.queued_prompt_items,
        task_runtime_status: &store.task_runtime_status,
        working_task_ids,
        task_live_telemetry: &store.task_live_telemetry,
        task_details: &store.task_details,
        task_live_reasoning_stream: &store.task_live_reasoning_stream,
        task_anomalies: &store.task_anomalies,
        is_disconnected: store.conn.last_probe_ok == Some(false),
    })
}

fn render_markdown_with_base(md: &str, daemon_base_url: &str) -> String {
    let html = render_safe_markdown_html(md);
    let base = daemon_base_url.trim().trim_end_matches('/');
    mux::mux2_lazy(
        base.is_empty(),
        (html, base),
        |(html, _)| html,
        |(html, base)| {
            html.replace(
                "/api/query/fs/raw?path=",
                &format!("{base}/api/query/fs/raw?path="),
            )
        },
    )
}

fn render_ask_user_card(turn_id: &str, ask: &AskUserCard) -> String {
    let tid = escape_html(turn_id);
    mux::mux_opt_lazy(
        ask.resolved_choice.as_ref(),
        |chosen| {
            format!(
                r#"<div class="ask-user-box" style="margin-top:10px;padding:11px 13px;border-radius:12px;background:var(--surface);border:1px solid color-mix(in srgb, var(--text) 10%, transparent);">{}<div style="font-size:12.5px;color:var(--text);margin-top:4px;">已确认选择：<strong>{}</strong></div></div>"#,
                render_dot_label(DotSemantic::Normal, "关键决策已拍板", true),
                escape_html(chosen)
            )
        },
        || {
            let mut opts = String::new();
            for opt in &ask.options {
                let clean = escape_html(opt);
                opts.push_str(&format!(
                    r#"<button type="button" class="mini-pill-action" data-ask-turn="{tid}" data-ask-choice="{clean}" style="background:var(--surface-raised);color:var(--text);">{clean}</button>"#
                ));
            }
            let opts_row = mux::mux2_lazy(
                opts.is_empty(),
                (),
                |_| String::new(),
                |_| format!(r#"<div style="display:flex;flex-wrap:wrap;gap:8px;">{opts}</div>"#),
            );
            format!(
                r#"<div class="ask-user-box" style="margin-top:10px;padding:12px 14px;border-radius:14px;background:var(--surface);border:1px solid color-mix(in srgb, var(--text) 16%, transparent);"><div style="margin-bottom:6px;">{}</div><div style="font-size:13.5px;color:var(--text);font-weight:600;margin-bottom:10px;white-space:pre-wrap;line-height:1.6;overflow-wrap:anywhere;word-break:break-word;">{}</div>{opts_row}<div class="v2-ask-custom-row"><textarea rows="2" class="v2-ask-custom-input" data-ask-custom-input="{tid}" placeholder="或输入自定义回复（Enter 发送，Shift+Enter 换行）…" autocomplete="off"></textarea><button type="button" class="v2-ask-custom-send" data-ask-custom-submit="{tid}">发送</button></div></div>"#,
                render_dot_label(DotSemantic::Abnormal, "需要您拍板确认", true),
                escape_html(&ask.question)
            )
        },
    )
}

fn fmt_compact_tokens_int(tokens: u64) -> String {
    mux::mux2_lazy(
        tokens >= 1_000_000,
        tokens,
        |tokens| {
            let tenths = tokens / 100_000;
            format!("{}.{}M tok", tenths / 10, tenths % 10)
        },
        |tokens| {
            mux::mux2_lazy(
                tokens >= 1_000,
                tokens,
                |tokens| {
                    let tenths = tokens / 100;
                    format!("{}.{}K tok", tenths / 10, tenths % 10)
                },
                |tokens| format!("{tokens} tok"),
            )
        },
    )
}

fn fmt_cache_pct_int(cached: u64, input: u64) -> Option<String> {
    mux::mux2_lazy(
        input == 0,
        input,
        |_| None,
        |input| {
            let tenths = cached.saturating_mul(1000) / input;
            let clamped = tenths.min(1000);
            Some(mux::mux2_owned(
                clamped % 10 == 0,
                format!("{}%", clamped / 10),
                format!("{}.{}%", clamped / 10, clamped % 10),
            ))
        },
    )
}

fn intake_stage_label(stage: &str) -> &'static str {
    let stage = stage.trim();
    mux::mux2(
        stage == "retrying",
        "正在重试路由",
        mux::mux2(
            stage == "dispatching" || stage == "executing",
            "正在接入执行",
            mux::mux2(stage == "queued", "正在排队等待槽位", "正在解析并路由"),
        ),
    )
}

fn live_step_icon_inner(icon_kind: &str) -> &'static str {
    mux::mux2(
        icon_kind == "terminal",
        r#"<rect x="2" y="3" width="12" height="10" rx="2"/><path d="M5 6.5L7 8.5L5 10.5"/><path d="M8.5 10.5H11"/>"#,
        mux::mux2(
            icon_kind == "file-read",
            r#"<path d="M4 2.5h5.5L12.5 5.5V13a.8.8 0 0 1-.8.8H4.3a.8.8 0 0 1-.8-.8V3.3a.8.8 0 0 1 .5-.8z"/><path d="M9 2.5V6h3.5"/><path d="M5.8 8.5h4.4M5.8 11h3"/>"#,
            mux::mux2(
                icon_kind == "file-edit",
                r#"<path d="M10.8 2.8a1.5 1.5 0 0 1 2.1 2.1L6.2 11.6 3.2 12.4l.8-3 6.8-6.6z"/>"#,
                mux::mux2(
                    icon_kind == "search",
                    r#"<circle cx="7" cy="7" r="4.2"/><path d="M10.3 10.3L13.5 13.5"/>"#,
                    mux::mux2(
                        icon_kind == "thinking",
                        r#"<circle cx="8" cy="8" r="5.5"/><path d="M8 5.2v3l2 1.2"/>"#,
                        mux::mux2(
                            icon_kind == "spinner" || icon_kind == "retry",
                            r#"<path d="M8 2.5a5.5 5.5 0 1 1-4.6 2.5"/>"#,
                            mux::mux2(
                                icon_kind == "error",
                                r#"<circle cx="8" cy="8" r="5.5"/><path d="M8 5v3.5"/><circle cx="8" cy="11" r=".5" fill="currentColor"/>"#,
                                mux::mux2(
                                    icon_kind == "check",
                                    r#"<path d="M3.5 8.3l3 3 6-6.2"/>"#,
                                    mux::mux2(
                                        icon_kind == "message",
                                        r#"<path d="M3 4.2A1.2 1.2 0 0 1 4.2 3h7.6A1.2 1.2 0 0 1 13 4.2v5.6a1.2 1.2 0 0 1-1.2 1.2H6.5L3.8 13v-2H4.2A1.2 1.2 0 0 1 3 9.8V4.2z"/>"#,
                                        r#"<path d="M9.8 3.2a3.2 3.2 0 0 0-3.9 4L2.8 10.3a1.2 1.2 0 0 0 1.7 1.7l3.1-3.1a3.2 3.2 0 0 0 4-3.9L9.8 6.8 8.2 5.2l1.6-2z"/>"#,
                                    ),
                                ),
                            ),
                        ),
                    ),
                ),
            ),
        ),
    )
}

fn render_live_step_svg(icon_kind: &str, spinning: bool) -> String {
    let inner = live_step_icon_inner(icon_kind);
    let spin_cls = mux::mux2(spinning, " is-spinning", "");
    format!(
        r#"<span class="v2-live-step-svg{spin_cls}" aria-hidden="true"><svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">{inner}</svg></span>"#
    )
}

fn render_live_ask_step_html(step: &crate::store::LiveJournalStep) -> String {
    let ask = step.ask.clone().unwrap_or_default();
    let is_fail = step.status == "fail" || step.status == "transient_error";
    let is_running = step.status == "running";
    let is_waiting = step.status == "waiting";
    let is_answered = ask.answer.is_some();
    let icon_kind = mux::mux2_lazy(
        is_fail,
        (),
        |_| "error",
        |_| mux::mux2_lazy(is_running, (), |_| "spinner", |_| "message"),
    );
    let glyph = render_live_step_svg(icon_kind, is_running);
    let mode_lbl = mux::mux2_lazy(
        ask.mode == "spec_confirm",
        (),
        |_| "需求规格与开工确认",
        |_| "需要您拍板确认",
    );
    let state_lbl = mux::mux2_lazy(
        is_fail,
        (),
        |_| "向用户确认未通过",
        |_| {
            mux::mux2_lazy(
                is_answered,
                (),
                |_| "已收到您的回复",
                |_| mux::mux2_lazy(is_waiting, (), |_| "等待您的回复", |_| mode_lbl),
            )
        },
    );
    let st_cls = mux::mux2_lazy(
        is_fail,
        (),
        |_| " is-fail",
        |_| mux::mux2(is_waiting, " is-waiting", mux::mux2(is_answered, " is-answered", "")),
    );
    let ts_html = mux::mux2_lazy(
        step.ts.is_empty(),
        &step.ts,
        |_| String::new(),
        |ts| format!(r#"<span class="v2-live-step-ts">{}</span>"#, escape_html(ts)),
    );
    let question_raw = mux::mux2_lazy(
        ask.question.trim().is_empty(),
        (),
        |_| step.detail.as_str(),
        |_| ask.question.as_str(),
    );
    let question_html = render_safe_markdown_html(question_raw);
    let error_html = mux::mux2_lazy(
        is_fail && !step.detail.trim().is_empty(),
        (),
        |_| {
            format!(
                r#"<div class="v2-live-ask-error">{}</div>"#,
                escape_html(step.detail.trim())
            )
        },
        |_| String::new(),
    );
    let mut opts = String::new();
    for opt in &ask.options {
        let selected = ask
            .answer
            .as_deref()
            .is_some_and(|a| a.trim() == opt.trim());
        opts.push_str(&format!(
            r#"<span class="v2-live-ask-option{}">{}</span>"#,
            mux::mux2(selected, " is-selected", ""),
            escape_html(opt)
        ));
    }
    let opts_html = mux::mux2_lazy(
        ask.options.is_empty(),
        (),
        |_| String::new(),
        |_| format!(r#"<div class="v2-live-ask-options">{opts}</div>"#),
    );
    let answer_html = mux::mux_opt_lazy(
        ask.answer.as_ref(),
        |ans| {
            format!(
                r#"<div class="v2-live-ask-answer">已选择：<strong>{}</strong></div>"#,
                escape_html(ans.trim())
            )
        },
        String::new,
    );
    format!(
        r#"<div class="v2-live-ask-step{st_cls}"><div class="v2-live-ask-head">{glyph}<span class="v2-live-ask-tag">{state_lbl}</span>{ts_html}</div><div class="v2-live-ask-question md-prose">{question_html}</div>{error_html}{opts_html}{answer_html}</div>"#
    )
}

fn render_live_turn_step_html(step: &crate::store::LiveJournalStep) -> String {
    let ask_html = mux::mux2_lazy(
        step.kind == "ask_user",
        step,
        |step| render_live_ask_step_html(step),
        |_| String::new(),
    );
    let is_running = step.status == "running";
    let is_transient_error = step.status == "transient_error";
    let is_fail = step.status == "fail" || is_transient_error;
    let icon_kind = mux::mux2(
        is_transient_error,
        "error",
        mux::mux2(
            is_running,
            "spinner",
            mux::mux2(step.icon_kind == "status", "tool", step.icon_kind.as_str()),
        ),
    );
    let glyph = render_live_step_svg(icon_kind, is_running);
    let st_cls = mux::mux2(
        is_fail,
        " is-fail",
        mux::mux2(is_running, " is-running", ""),
    );
    let speed_html = mux::mux2_lazy(
        step.token_speed_label.is_empty(),
        &step.token_speed_label,
        |_| String::new(),
        |spd| format!(r#"<span class="v2-live-step-speed tabular">{}</span>"#, escape_html(spd)),
    );
    let ts_html = mux::mux2_lazy(
        step.ts.is_empty(),
        &step.ts,
        |_| String::new(),
        |ts| format!(r#"<span class="v2-live-step-ts">{}</span>"#, escape_html(ts)),
    );
    let generic_html = mux::mux2_lazy(
        step.detail.trim().is_empty(),
        step,
        |step| {
            format!(
                r#"<div class="v2-live-step-row{st_cls}">{glyph}<span class="v2-live-step-title">{}</span>{speed_html}{ts_html}</div>"#,
                escape_html(&step.title)
            )
        },
        |step| {
            format!(
                r#"<details class="v2-live-step-item{st_cls}"><summary class="v2-live-step-row">{glyph}<span class="v2-live-step-title">{}</span>{speed_html}{ts_html}<span class="v2-live-step-chevron" aria-hidden="true">▸</span></summary><pre class="v2-live-step-detail">{}</pre></details>"#,
                escape_html(&step.title),
                escape_html(&step.detail)
            )
        },
    );
    mux::mux2_lazy(
        step.kind == "ask_user",
        &ask_html,
        |ask_html| ask_html.clone(),
        |_| generic_html,
    )
}

fn render_live_detail_body(d: &TaskDetailView, is_open: bool) -> String {
    mux::mux2_lazy(
        is_open,
        d,
        |d| {
            let mut out = String::new();
            out.push_str(&mux::mux2_lazy(
                d.live_prose.trim().is_empty(),
                &d.live_prose,
                |_| String::new(),
                |prose| {
                    format!(
                        r#"<div class="v2-live-prose md-prose">{}</div>"#,
                        render_safe_markdown_html(prose)
                    )
                },
            ));
            out.push_str(&mux::mux2_lazy(
                d.live_steps.is_empty(),
                &d.live_steps,
                |_| String::new(),
                |steps| {
                    let mut block = String::from(r#"<div class="v2-live-step-list">"#);
                    for step in steps.as_slice() {
                        block.push_str(&render_live_turn_step_html(step));
                    }
                    block.push_str("</div>");
                    block
                },
            ));
            out
        },
        |_| String::new(),
    )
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
    meta_parts.push(mux::mux2_lazy(
        started_at.is_empty(),
        started_at,
        |_| String::new(),
        |started_at| {
            format!(
                r#"<span class="v2-live-meta-item" data-live-started-at="{}" data-live-timer-fmt="zh">处理中…</span>"#,
                escape_html(started_at)
            )
        },
    ));
    meta_parts.push(mux::mux2_lazy(
        last_activity_at.is_empty(),
        last_activity_at,
        |_| String::new(),
        |last_activity_at| {
            format!(
                r#"<span class="v2-live-meta-item" data-live-activity-at="{}" data-live-activity-prefix="最近活动 ">最近活动 刚刚</span>"#,
                escape_html(last_activity_at)
            )
        },
    ));
    meta_parts.push(mux::mux_opt_lazy(
        tele,
        |t| {
            let mut parts = Vec::new();
            parts.push(mux::mux2_lazy(t.step_count > 0, t.step_count, |n| format!(r#"<span class="v2-live-meta-item">共 {n} 步</span>"#), |_| String::new()));
            parts.push(mux::mux2_lazy(t.model_calls > 0, t.model_calls, |n| format!(r#"<span class="v2-live-meta-item">调用 {n} 次</span>"#), |_| String::new()));
            parts.push(mux::mux2_lazy(t.total_tokens > 0, t.total_tokens, |tokens| {
                    format!(
                        r#"<span class="v2-live-meta-item">{}</span>"#,
                        escape_html(&fmt_compact_tokens_int(tokens))
                    )
                }, |_| String::new()));
            parts.push(mux::mux_opt_lazy(
                fmt_cache_pct_int(t.cached_input_tokens, t.input_tokens),
                |pct| format!(r#"<span class="v2-live-meta-item">缓存 {pct}</span>"#),
                String::new,
            ));
            parts.push(mux::mux2_lazy(
                t.model.is_empty(),
                &t.model,
                |_| String::new(),
                |model| {
                    format!(
                        r#"<span class="v2-live-meta-item v2-live-model">{}</span>"#,
                        escape_html(model)
                    )
                },
            ));
            parts
                .into_iter()
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join(r#"<span class="v2-live-sep">·</span>"#)
        },
        String::new,
    ));
    let meta_html = meta_parts
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(r#"<span class="v2-live-sep">·</span>"#);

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

    let is_waiting_turn = !is_abnormal
        && !is_running
        && matches!(
            task.status,
            ha_types::TaskStatus::Waiting
                | ha_types::TaskStatus::Queued
                | ha_types::TaskStatus::Created
        );
    let dot_cls = mux::priority_mux(
        [
            (is_abnormal, "v2-live-breathe-dot is-alert"),
            (is_running, "v2-live-breathe-dot"),
            (is_waiting_turn, "v2-live-breathe-dot is-wait"),
        ],
        "v2-live-breathe-dot is-idle",
    );
    let headline_cls = mux::mux2(is_running, "v2-live-headline is-active", "v2-live-headline");
    let (toggle_lbl, chevron) = mux::mux2(is_open, ("收起", "▾"), ("展开", "▸"));
    let chev_open_cls = mux::mux2(is_open, " is-open", "");

    let mut out = format!(r#"<div class="v2-live-turn-box" data-live-task-id="{tid}">"#);
    out.push_str(&mux::mux2_lazy(
        meta_html.is_empty(),
        &meta_html,
        |_| String::new(),
        |meta_html| format!(r#"<div class="v2-live-telemetry-row">{meta_html}</div>"#),
    ));
    out.push_str(&format!(
        r#"<div class="v2-live-head-row"><button type="button" class="v2-live-headline-btn" data-toggle-fold="{}" aria-expanded="{is_open}"><span class="{dot_cls}" aria-hidden="true"></span><span class="{headline_cls}">{}</span><span class="v2-live-chevron{chev_open_cls}" aria-hidden="true"><span class="v2-fold-badge-lbl">{toggle_lbl}</span><span class="v2-fold-badge-arrow">{chevron}</span></span></button><button type="button" class="v2-live-drill-link" data-drill-task="{tid}">查看轨迹 ›</button></div>"#,
        escape_html(&fold_key),
        escape_html(headline)
    ));
    out.push_str(&mux::mux_opt_lazy(
        detail,
        |d| render_live_detail_body(d, is_open),
        String::new,
    ));
    out.push_str("</div>");
    out
}


fn merge_live_thinking(authoritative: &str, stream: &str) -> String {
    let auth = authoritative.trim();
    let live = stream.trim();
    mux::mux2_lazy(
        live.is_empty(),
        (auth, live),
        |(auth, _)| auth.to_string(),
        |(auth, live)| {
            mux::mux2_lazy(
                auth.is_empty(),
                live,
                |live| live.to_string(),
                |live| {
                    mux::mux2_lazy(
                        auth.contains(live),
                        auth,
                        |auth| auth.to_string(),
                        |auth| format!("{auth}\n\n{live}"),
                    )
                },
            )
        },
    )
}

fn render_live_thinking_block(
    task: &TaskSnapshot,
    thinking: &str,
    active: bool,
    active_live: bool,
    expanded: bool,
) -> String {
    let tid = escape_html(&task.task_id);
    let icon = render_live_step_svg(mux::mux2(active, "spinner", "thinking"), active);
    let label = mux::mux2(active, "思考中", "思考");
    let title_cls = mux::mux2(active, "v2-live-thinking-title is-active", "v2-live-thinking-title");
    let section_cls = mux::mux2(
        expanded,
        "v2-live-thinking is-expanded",
        mux::mux2(active_live, "v2-live-thinking is-live-thinking", "v2-live-thinking"),
    );
    let body_cls = mux::mux2(
        expanded,
        "v2-live-thinking-body is-expanded",
        mux::mux2(active_live, "v2-live-thinking-body is-live-thinking", "v2-live-thinking-body"),
    );
    format!(
        r#"<section class="{section_cls}" data-live-thinking-task="{tid}"><div class="v2-live-thinking-head">{icon}<span class="{title_cls}">{label}</span></div><div class="{body_cls} md-prose" data-live-autoscroll="1">{}</div></section>"#,
        render_safe_markdown_html(thinking)
    )
}

fn render_task_telemetry_row_html(
    task: &TaskSnapshot,
    tele: Option<&TaskLiveTelemetry>,
    detail: Option<&TaskDetailView>,
    is_disconnected: bool,
    compact_capsule: bool,
) -> String {
    let started_at = tele
        .map(|t| t.started_at.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            detail
                .map(|d| d.started_at.as_str())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| (!task.created_at.trim().is_empty()).then_some(task.created_at.trim()))
        .unwrap_or("");
    let last_activity_at = tele
        .map(|t| t.last_activity_at.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            detail
                .map(|d| d.last_activity_at.as_str())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| (!task.updated_at.trim().is_empty()).then_some(task.updated_at.trim()))
        .or_else(|| (!task.created_at.trim().is_empty()).then_some(task.created_at.trim()))
        .unwrap_or("");
    let detail_cls = mux::mux2(compact_capsule, "", " v2-live-meta-detail");
    let mut items: Vec<String> = Vec::new();
    items.extend((!compact_capsule && is_disconnected).then(|| {
        r#"<span class="v2-live-meta-item v2-live-disconnected" style="color:var(--status-danger);">连接已断开 · 状态待同步</span>"#.to_string()
    }));
    items.extend((!compact_capsule && !is_disconnected && !started_at.is_empty()).then(|| {
        format!(
            r#"<span class="v2-live-meta-item" data-live-started-at="{}" data-live-timer-fmt="zh">处理中…</span>"#,
            escape_html(started_at)
        )
    }));
    items.extend((!last_activity_at.is_empty()).then(|| {
        format!(
            r#"<span class="v2-live-meta-item" data-live-activity-at="{}" data-live-activity-prefix="距上次执行 ">距上次执行 刚刚</span>"#,
            escape_html(last_activity_at)
        )
    }));
    tele.iter().for_each(|t| {
        items.extend((!compact_capsule && t.step_count > 0).then(|| {
            format!(
                r#"<span class="v2-live-meta-item">共 {} 步</span>"#,
                t.step_count
            )
        }));
        let last_input = t.last_request_input_tokens;
        let last_output = t.last_request_output_tokens;
        let last_cached = t.last_request_cached_input_tokens;
        let cache_pct = mux::mux2_owned(
            last_input > 0 && last_cached > 0,
            fmt_cache_pct_int(last_cached, last_input),
            fmt_cache_pct_int(t.cached_input_tokens, t.input_tokens),
        );
        items.extend(cache_pct.map(|pct| {
            format!(
                r#"<span class="v2-live-meta-item{detail_cls} tabular">缓存命中 {}</span>"#,
                escape_html(&pct)
            )
        }));
        let speed_lbl = (!compact_capsule)
            .then(|| {
                t.token_speed_tps()
                    .map(crate::store::format_token_speed_label)
                    .filter(|s| !s.is_empty())
            })
            .flatten();
        items.extend(speed_lbl.map(|spd| {
            format!(
                r#"<span class="v2-live-meta-item v2-live-meta-detail v2-live-speed tabular">速度 {}</span>"#,
                escape_html(&spd)
            )
        }));
        items.extend((!compact_capsule && last_input > 0).then(|| {
            format!(
                r#"<span class="v2-live-meta-item v2-live-meta-detail">上下文 {}</span>"#,
                escape_html(&fmt_compact_tokens_int(last_input))
            )
        }));
        items.extend((last_input > 0).then(|| {
            let single = last_input.saturating_add(last_output);
            format!(
                r#"<span class="v2-live-meta-item{detail_cls} tabular">单次请求 {}</span>"#,
                escape_html(&fmt_compact_tokens_int(single))
            )
        }));
    });
    let model = tele
        .map(|t| t.model.trim())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            compact_capsule
                .then(|| task.model_override.as_deref().map(str::trim))
                .flatten()
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("");
    items.extend((!model.is_empty()).then(|| {
        format!(
            r#"<span class="v2-live-meta-item{detail_cls} v2-live-model">模型 {}</span>"#,
            escape_html(model)
        )
    }));
    let (tag, cls) = mux::mux2(
        compact_capsule,
        ("span", "v2-live-telemetry-row v2-live-capsule-telemetry"),
        ("div", "v2-live-telemetry-row v2-live-inline-telemetry"),
    );
    mux::mux2_lazy(
        items.is_empty(),
        (),
        |_| String::new(),
        |_| {
            format!(
                r#"<{tag} class="{cls}">{}</{tag}>"#,
                items.join(r#"<span class="v2-live-sep">·</span>"#)
            )
        },
    )
}

fn render_live_inline_telemetry_html(
    task: &TaskSnapshot,
    tele: Option<&TaskLiveTelemetry>,
    detail: Option<&TaskDetailView>,
    is_disconnected: bool,
) -> String {
    render_task_telemetry_row_html(task, tele, detail, is_disconnected, false)
}

fn latest_thinking_line(thinking: &str) -> String {
    let line = thinking
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .trim_start_matches(|c: char| c == '#' || c == '-' || c == '*' || c.is_whitespace());
    line.chars().take(140).collect()
}

const PLAN_HEADER_GLYPH_SVG: &str = r#"<svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden="true"><rect x="1.5" y="1.5" width="13" height="13" rx="1.5" stroke="currentColor" stroke-width="1.6"/><path d="M4.5 5.5h7M4.5 8h7M4.5 10.5h4.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="square"/></svg>"#;
const PLAN_CHECK_DONE_SVG: &str = r#"<svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden="true"><rect x="1" y="1" width="14" height="14" rx="2" fill="currentColor"/><path d="M4.2 8.2l2.5 2.6 5.1-5.4" fill="none" stroke="var(--bg)" stroke-width="2" stroke-linecap="square" stroke-linejoin="miter"/></svg>"#;
const PLAN_CHECK_ACTIVE_SVG: &str = r#"<svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden="true"><rect x="1.5" y="1.5" width="13" height="13" rx="2" fill="none" stroke="currentColor" stroke-width="1.8"/><rect x="4.8" y="4.8" width="6.4" height="6.4" rx="0.5" fill="currentColor"/></svg>"#;
const PLAN_CHECK_PENDING_SVG: &str = r#"<svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden="true"><rect x="1.5" y="1.5" width="13" height="13" rx="2" fill="none" stroke="currentColor" stroke-width="1.6"/></svg>"#;
const PLAN_CHECK_FAIL_SVG: &str = r#"<svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden="true"><rect x="1.5" y="1.5" width="13" height="13" rx="2" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M5 5l6 6M11 5l-6 6" stroke="currentColor" stroke-width="1.8" stroke-linecap="square"/></svg>"#;
const PLAN_CHECK_MUTED_SVG: &str = r#"<svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden="true"><rect x="1.5" y="1.5" width="13" height="13" rx="2" fill="none" stroke="currentColor" stroke-width="1.5" stroke-dasharray="2.5 2"/><path d="M4.8 8h6.4" stroke="currentColor" stroke-width="1.6" stroke-linecap="square"/></svg>"#;

struct PlanStepVisualMeta {
    zh_label: &'static str,
    row_cls: &'static str,
    check_cls: &'static str,
    check_svg: &'static str,
    is_done: bool,
    is_active: bool,
}

const PLAN_STEP_VISUAL_TABLE: &[(&str, PlanStepVisualMeta)] = &[
    (
        "done",
        PlanStepVisualMeta {
            zh_label: "已完成",
            row_cls: "is-done",
            check_cls: "is-done",
            check_svg: PLAN_CHECK_DONE_SVG,
            is_done: true,
            is_active: false,
        },
    ),
    (
        "completed",
        PlanStepVisualMeta {
            zh_label: "已完成",
            row_cls: "is-done",
            check_cls: "is-done",
            check_svg: PLAN_CHECK_DONE_SVG,
            is_done: true,
            is_active: false,
        },
    ),
    (
        "in_progress",
        PlanStepVisualMeta {
            zh_label: "进行中",
            row_cls: "is-active",
            check_cls: "is-active",
            check_svg: PLAN_CHECK_ACTIVE_SVG,
            is_done: false,
            is_active: true,
        },
    ),
    (
        "inprogress",
        PlanStepVisualMeta {
            zh_label: "进行中",
            row_cls: "is-active",
            check_cls: "is-active",
            check_svg: PLAN_CHECK_ACTIVE_SVG,
            is_done: false,
            is_active: true,
        },
    ),
    (
        "failed",
        PlanStepVisualMeta {
            zh_label: "失败",
            row_cls: "is-fail",
            check_cls: "is-fail",
            check_svg: PLAN_CHECK_FAIL_SVG,
            is_done: false,
            is_active: false,
        },
    ),
    (
        "skipped",
        PlanStepVisualMeta {
            zh_label: "已跳过",
            row_cls: "is-muted",
            check_cls: "is-muted",
            check_svg: PLAN_CHECK_MUTED_SVG,
            is_done: false,
            is_active: false,
        },
    ),
    (
        "removed",
        PlanStepVisualMeta {
            zh_label: "已移除",
            row_cls: "is-muted",
            check_cls: "is-muted",
            check_svg: PLAN_CHECK_MUTED_SVG,
            is_done: false,
            is_active: false,
        },
    ),
    (
        "edited",
        PlanStepVisualMeta {
            zh_label: "已调整",
            row_cls: "is-pending",
            check_cls: "is-pending",
            check_svg: PLAN_CHECK_PENDING_SVG,
            is_done: false,
            is_active: false,
        },
    ),
];

const DEFAULT_PLAN_STEP_VISUAL: PlanStepVisualMeta = PlanStepVisualMeta {
    zh_label: "待办",
    row_cls: "is-pending",
    check_cls: "is-pending",
    check_svg: PLAN_CHECK_PENDING_SVG,
    is_done: false,
    is_active: false,
};

// @table:decisions object=TerminalPlanStepNormalize module=borderless_stream_chip
const TERMINAL_PLAN_STEP_NORMALIZE_TABLE: &[(&str, bool, &str)] = &[
    ("pending", true, "done"),
    ("in_progress", true, "done"),
    ("edited", true, "done"),
    ("pending", false, "skipped"),
    ("in_progress", false, "skipped"),
    ("edited", false, "skipped"),
];

// @table:decisions object=TerminalStatusLabelOutcome module=borderless_stream_chip
const TERMINAL_STATUS_LABEL_TABLE: &[(&str, bool)] = &[
    ("succeeded", true),
    ("done", true),
    ("completed", true),
    ("已完成", true),
    ("已结束", true),
    ("failed", false),
    ("stopped", false),
    ("cancelled", false),
    ("canceled", false),
    ("已失败", false),
    ("已停止", false),
    ("已取消", false),
    ("异常", false),
];

fn terminal_status_label_outcome(label: &str) -> Option<bool> {
    let key = label.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(TERMINAL_STATUS_LABEL_TABLE, |(k, _)| *k == key.as_str())
        .expect("unique TERMINAL_STATUS_LABEL_TABLE rule")
        .map(|(_, ok)| *ok)
}

fn normalize_plan_steps_for_terminal(
    steps: Vec<(String, String)>,
    terminal_succeeded: Option<bool>,
) -> Vec<(String, String)> {
    let Some(task_succeeded) = terminal_succeeded else {
        return steps;
    };
    steps
        .into_iter()
        .map(|(st, title)| {
            let key = st.trim().to_ascii_lowercase();
            let mapped = appsdk_table_engine::find_rule(
                TERMINAL_PLAN_STEP_NORMALIZE_TABLE,
                |(cur, ok, _)| *cur == key.as_str() && *ok == task_succeeded,
            )
            .expect("unique TERMINAL_PLAN_STEP_NORMALIZE_TABLE rule")
            .map(|(_, _, next)| (*next).to_string())
            .unwrap_or(st);
            (mapped, title)
        })
        .collect()
}

fn plan_step_visual_meta(status: &str) -> &'static PlanStepVisualMeta {
    let key = status.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(PLAN_STEP_VISUAL_TABLE, |(k, _)| *k == key.as_str())
        .expect("unique PLAN_STEP_VISUAL_TABLE rule")
        .map(|(_, v)| v)
        .unwrap_or(&DEFAULT_PLAN_STEP_VISUAL)
}

fn render_plan_checklist_items_html(steps: &[(String, String)]) -> String {
    let items: String = steps
        .iter()
        .enumerate()
        .map(|(idx, (st, title))| {
            let meta = plan_step_visual_meta(st);
            let step_no = idx + 1;
            format!(
                r#"<li class="v2-live-plan-item {}" data-plan-step-state="{}"><span class="v2-live-plan-check {}" aria-hidden="true">{}</span><span class="v2-live-plan-idx tabular">{step_no:02}</span><span class="v2-live-plan-step-title">{}</span><span class="v2-live-plan-step-status">{}</span></li>"#,
                meta.row_cls,
                meta.check_cls,
                meta.check_cls,
                meta.check_svg,
                escape_html(title),
                meta.zh_label,
            )
        })
        .collect();
    format!(r#"<ol class="v2-live-plan-list">{items}</ol>"#)
}

fn render_live_plan_card_html(
    task: &TaskSnapshot,
    detail: Option<&crate::store::TaskDetailView>,
    folds: &crate::ops::FoldSet,
) -> String {
    let task_steps: Vec<(String, String)> = task
        .plan_steps
        .iter()
        .filter(|s| s.status != ha_types::PlanStepStatus::Removed)
        .map(|s| {
            (
                crate::live_sync::plan_step_status_str(s.status).to_string(),
                s.title.clone(),
            )
        })
        .collect();
    let raw_steps: Vec<(String, String)> = mux::mux2_lazy(
        task_steps.is_empty(),
        (),
        |_| {
            detail
                .map(|d| {
                    d.plan_steps
                        .iter()
                        .filter(|(st, _)| !st.eq_ignore_ascii_case("removed"))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        },
        |_| task_steps,
    );
    let is_terminal = task.status.is_terminal() || task.stage == Some(ha_types::TaskStage::Closed);
    let terminal_succeeded = is_terminal.then_some(task.status == ha_types::TaskStatus::Succeeded);
    let steps = normalize_plan_steps_for_terminal(raw_steps, terminal_succeeded);
    mux::mux2_lazy(
        steps.is_empty(),
        (),
        |_| String::new(),
        |_| {
            let total = steps.len();
            let done_count = steps
                .iter()
                .filter(|(st, _)| plan_step_visual_meta(st).is_done)
                .count();
            let progress_pct = mux::mux2(total == 0, 0usize, done_count.saturating_mul(100) / total);
            let all_done_cls = mux::mux2(
                total > 0 && (done_count == total || is_terminal),
                " is-complete",
                "",
            );
            let active_title = (!is_terminal).then(|| {
                steps
                    .iter()
                    .find(|(st, _)| plan_step_visual_meta(st).is_active)
                    .map(|(_, t)| t.as_str())
            }).flatten();
            let plan_title = mux::mux2(
                is_terminal,
                mux::mux2(terminal_succeeded == Some(true), "执行计划 · 已完成", "执行计划 · 已结束"),
                "执行计划",
            );
            let tid = escape_html(&task.task_id);
            let fold_key = format!("live_plan:{}", task.task_id);
            let esc_fold_key = escape_html(&fold_key);
            let is_open = folds.is_open_or(&fold_key, !is_terminal);
            let (toggle_lbl, toggle_mark) = mux::mux2(is_open, ("收起", "−"), ("展开", "+"));
            let open_cls = mux::mux2(is_open, " is-open", "");
            let collapsed_hint = mux::mux2_lazy(
                is_open,
                (),
                |_| String::new(),
                |_| {
                    mux::mux_opt_lazy(
                        active_title,
                        |t| {
                            format!(
                                r#"<span class="v2-live-plan-active-hint">{}</span>"#,
                                escape_html(t)
                            )
                        },
                        String::new,
                    )
                },
            );
            let list_html = mux::mux2_lazy(
                is_open,
                (),
                |_| render_plan_checklist_items_html(&steps),
                |_| String::new(),
            );
            format!(
                r#"<section class="v2-live-plan-card{all_done_cls}" data-live-plan-task="{tid}"><button type="button" class="v2-live-plan-head" data-toggle-fold="{esc_fold_key}" aria-expanded="{is_open}"><span class="v2-live-plan-title-wrap"><span class="v2-live-plan-glyph" aria-hidden="true">{PLAN_HEADER_GLYPH_SVG}</span><span class="v2-live-plan-kicker">PLAN</span><span class="v2-live-plan-title">{plan_title}</span><span class="v2-live-plan-progress tabular">{done_count}/{total}</span>{collapsed_hint}</span><span class="v2-live-plan-toggle{open_cls}" aria-hidden="true"><span class="v2-live-plan-toggle-mark">{toggle_mark}</span><span>{toggle_lbl}</span></span></button><div class="v2-live-plan-bar" aria-hidden="true"><div class="v2-live-plan-bar-fill{all_done_cls}" style="width:{progress_pct}%"></div></div>{list_html}</section>"#
            )
        },
    )
}

fn render_live_inline_turn_html(
    vm: &StreamCanvasViewModel<'_>,
    task: &TaskSnapshot,
    tree_depth: usize,
    parent_title: Option<&str>,
    is_last_child: bool,
    has_children: bool,
    show_tile_collapse_btn: bool,
) -> String {
    let detail = vm.task_details.get(&task.task_id);
    let is_terminal = task.status.is_terminal() || task.stage == Some(ha_types::TaskStage::Closed);
    let raw_prose = detail.map(|d| d.live_prose.trim()).unwrap_or("");
    let prose = mux::mux2_lazy(
        raw_prose.is_empty() && is_terminal,
        (),
        |_| {
            task.checkpoint
                .as_ref()
                .map(|c| c.summary.trim())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    detail
                        .map(|d| d.output_markdown.trim())
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or("")
        },
        |_| raw_prose,
    );
    let live_stream_raw = vm
        .task_live_reasoning_stream
        .get(&task.task_id)
        .map(String::as_str)
        .unwrap_or("");
    let streaming_reasoning = !live_stream_raw.trim().is_empty();
    let detail_thinking = detail.map(|d| d.live_thinking.as_str()).unwrap_or("");
    let thinking_merged = merge_live_thinking(detail_thinking, live_stream_raw);
    let thinking = thinking_merged.trim();
    let empty_steps: &[crate::store::LiveJournalStep] = &[];
    let steps = detail.map(|d| d.live_steps.as_slice()).unwrap_or(empty_steps);
    let last_step = steps.last();
    let transient_err = last_step
        .filter(|s| s.status == "transient_error")
        .filter(|_| task.status.is_live() && task.status != ha_types::TaskStatus::ReadyForReview);
    let waiting_question = detail.and_then(|d| d.waiting_question.as_ref());
    let is_failed = task.status == ha_types::TaskStatus::Failed;
    let is_abnormal = matches!(
        task.status,
        ha_types::TaskStatus::Blocked | ha_types::TaskStatus::Failed
    );
    let anomaly_msg = vm
        .task_anomalies
        .get(&task.task_id)
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty());
    let error_text_opt = task
        .error
        .as_ref()
        .map(|e| e.message.as_str())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            detail
                .and_then(|d| d.error_text.as_deref())
                .filter(|s| !s.trim().is_empty())
        })
        .or(anomaly_msg);
    let has_real_error = task.error.is_some()
        || detail
            .and_then(|d| d.error_text.as_deref())
            .is_some_and(|s| !s.trim().is_empty());
    let show_error_card = is_failed
        || task.status == ha_types::TaskStatus::Blocked
        || (has_real_error
            && !matches!(
                task.status,
                ha_types::TaskStatus::Running
                    | ha_types::TaskStatus::Succeeded
                    | ha_types::TaskStatus::Stopped
            ));
    let is_disconnected = vm.is_disconnected && task.status.is_live();
    let empty_turn = !task.status.is_live()
        && task.plan_steps.is_empty()
        && prose.is_empty()
        && thinking.is_empty()
        && steps.is_empty()
        && transient_err.is_none()
        && !show_error_card
        && !is_disconnected
        && task.pending_ask.is_none()
        && waiting_question.is_none();
    mux::mux2_lazy(
        empty_turn,
        (),
        |_| String::new(),
        |_| {
    let tid = escape_html(&task.task_id);
    let is_running = session_task_is_working(vm, task);
    let is_waiting = session_task_is_waiting(vm, task);
    let head_visual = crate::ops::resolve_live_stream_head_visual(
        transient_err.is_some() || is_disconnected || anomaly_msg.is_some(),
        is_abnormal,
        is_running && !is_disconnected,
    );
    let head_icon = render_live_step_svg(head_visual.icon_kind, head_visual.icon_spinning);
    let pending_ask: Option<AskUserCard> = mux::mux2_lazy(
        task.pending_ask.is_some() || task.status == ha_types::TaskStatus::Waiting,
        (),
        |_| {
            task.pending_ask
                .as_ref()
                .map(|pa| AskUserCard {
                    question: pa.question.clone(),
                    options: pa.options.iter().map(|o| o.label.clone()).collect(),
                    resolved_choice: None,
                })
                .or_else(|| {
                    waiting_question.map(|wq| {
                        let opts = steps
                            .iter()
                            .rev()
                            .filter_map(|s| s.ask.as_ref())
                            .find(|a| !a.options.is_empty())
                            .map(|a| a.options.clone())
                            .unwrap_or_else(|| vec!["确认继续".to_string()]);
                        AskUserCard {
                            question: wq.clone(),
                            options: opts,
                            resolved_choice: None,
                        }
                    })
                })
        },
        |_| None,
    );
    let pending_ask_q = pending_ask
        .as_ref()
        .map(|a| a.question.trim().to_string())
        .unwrap_or_default();
    let pending_ask_html = mux::mux_opt_lazy(
        pending_ask.as_ref(),
        |card| {
            format!(
                r#"<div class="v2-live-ask-wrap">{}</div>"#,
                render_ask_user_card(&format!("task-{}", task.task_id), card)
            )
        },
        String::new,
    );
    // Reasoning steps render in the dedicated thinking block; everything else is an
    // execution/tool action row shown in the collapsible live body. Skip ask_user rows
    // already represented by the structured pending-ask card.
    let visible_steps: Vec<&crate::store::LiveJournalStep> = steps
        .iter()
        .filter(|s| {
            let dup_pending = s.kind == "ask_user"
                && s.status != "fail"
                && pending_ask.is_some()
                && (s.status == "waiting"
                    || (!pending_ask_q.is_empty()
                        && s.ask
                            .as_ref()
                            .is_some_and(|a| a.question.trim() == pending_ask_q)));
            s.kind != "reasoning" && !dup_pending
        })
        .collect();
    let running_step = visible_steps.iter().rev().find(|s| s.status == "running").copied();
    let latest_visible_step = visible_steps.last().copied();
    let thinking_active = is_running
        && !is_disconnected
        && (streaming_reasoning
            || (running_step.is_none()
                && transient_err.is_none()
                && anomaly_msg.is_none()
                && last_step.is_some_and(|s| s.kind == "reasoning")));
    let headline = mux::mux2_lazy(
        is_disconnected,
        (),
        |_| "连接已断开 · 状态待同步".to_string(),
        |_| {
            mux::mux_opt_lazy(
                transient_err,
                |step| {
                    let err_text = mux::mux2(
                        step.detail.trim().is_empty(),
                        step.title.as_str(),
                        step.detail.as_str(),
                    );
                    err_text.trim().to_string()
                },
                || {
                    mux::mux_opt_lazy(
                        anomaly_msg.filter(|_| is_running),
                        |msg| msg.trim().to_string(),
                        || {
                            mux::mux2_lazy(
                                is_failed,
                                (),
                                |_| error_text_opt.unwrap_or("执行失败").to_string(),
                                |_| {
                                    mux::mux2_lazy(
                                        pending_ask.is_some(),
                                        (),
                                        |_| "等待您的确认".to_string(),
                                        |_| {
                                            mux::mux_opt_lazy(
                                                running_step.or(latest_visible_step),
                                                |step| step.title.clone(),
                                                || {
                                                    let detail_headline = detail
                                                        .map(|d| d.latest_headline.trim())
                                                        .unwrap_or("");
                                                    let generic_model_progress =
                                                        detail_headline.starts_with("请求模型推理");
                                                    let status_fallback = mux::mux2_lazy(
                                                        is_running,
                                                        (),
                                                        |_| "正在请求模型推理…".to_string(),
                                                        |_| {
                                                            mux::mux2_lazy(
                                                                matches!(
                                                                    task.status,
                                                                    ha_types::TaskStatus::Created
                                                                        | ha_types::TaskStatus::Queued
                                                                ),
                                                                (),
                                                                |_| "排队等待执行…".to_string(),
                                                                |_| task_status_short_label(task).to_string(),
                                                            )
                                                        },
                                                    );
                                                    let fallback = mux::mux2_lazy(
                                                        detail_headline.is_empty()
                                                            || detail_headline == "继续处理任务中"
                                                            || generic_model_progress,
                                                        (),
                                                        |_| status_fallback,
                                                        |_| detail_headline.to_string(),
                                                    );
                                                    mux::mux2_lazy(
                                                        thinking.is_empty(),
                                                        (),
                                                        |_| {
                                                            mux::mux2_lazy(
                                                                thinking_active,
                                                                (),
                                                                |_| "思考中".to_string(),
                                                                |_| fallback,
                                                            )
                                                        },
                                                        |_| latest_thinking_line(thinking),
                                                    )
                                                },
                                            )
                                        },
                                    )
                                },
                            )
                        },
                    )
                },
            )
        },
    );
    let dot_cls = mux::priority_mux(
        [
            (is_abnormal || is_disconnected, "v2-live-breathe-dot is-alert"),
            (is_running, "v2-live-breathe-dot"),
            (is_waiting, "v2-live-breathe-dot is-wait"),
        ],
        "v2-live-breathe-dot is-idle",
    );
    let title = mux::mux2_lazy(
        task.title.trim().is_empty(),
        (),
        |_| "执行中".to_string(),
        |_| escape_html(task.title.trim()),
    );
    let tele = vm.task_live_telemetry.get(&task.task_id);
    let telemetry_html = render_live_inline_telemetry_html(
        task,
        tele,
        detail,
        is_disconnected,
    );
    let formatted_wait_text = tele
        .map(|t| format_wait_countdown_and_detail(&t.wait_detail, &t.wait_fire_at, vm.now_ms))
        .unwrap_or_default();
    let wait_banner_html = mux::mux2_lazy(
        is_waiting && !is_abnormal && !is_disconnected && !formatted_wait_text.is_empty(),
        formatted_wait_text,
        |txt| {
            format!(
                r#"<div class="v2-live-wait-banner" data-wait-task="{tid}">{}</div>"#,
                escape_html(&txt)
            )
        },
        |_| String::new(),
    );
    let is_child_turn = task.parent_task_id.is_some()
        || tree_depth > 0
        || !crate::ops::is_user_facing_interactive_task(task);
    let recovery_class = detail
        .and_then(|d| d.recovery_class.as_deref())
        .or_else(|| {
            task.error
                .as_ref()
                .and_then(|e| e.recovery_class.map(ha_types::ErrorRecoveryClass::as_str))
        });
    let error_card_mode = crate::ops::resolve_inline_error_card_mode(
        show_error_card,
        is_child_turn,
        recovery_class,
    );
    let error_card_html = mux::mux2_lazy(
        error_card_mode == crate::ops::InlineErrorCardMode::Hidden,
        (),
        |_| String::new(),
        |_| {
            mux::mux2_lazy(
                error_card_mode == crate::ops::InlineErrorCardMode::SubduedChildNote,
                (),
                |_| {
                    let err_body = error_text_opt.unwrap_or("执行失败");
                    let is_auto_recoverable = matches!(
                        recovery_class,
                        Some("recoverable_infra" | "recoverable_with_provider_switch")
                    );
                    let child_lbl = mux::mux2(
                        is_auto_recoverable,
                        "等待主任务恢复",
                        "已失败 · 由主任务处理",
                    );
                    format!(
                        r#"<div class="v2-live-child-error-note" data-inline-child-error-task="{tid}" style="margin-top:6px;padding:6px 8px;border-radius:6px;background:var(--surface);border:1px solid var(--edge);display:flex;align-items:center;justify-content:space-between;gap:8px;"><div style="min-width:0;font-size:12px;line-height:1.4;color:var(--text-muted);overflow-wrap:anywhere;word-break:break-word;">{} · {}</div><button type="button" class="mini-pill-action" data-drill-task="{tid}" style="flex-shrink:0;background:transparent;color:var(--text-muted);border-radius:6px;padding:3px 6px;font-size:12px;">查看轨迹 ›</button></div>"#,
                        escape_html(child_lbl),
                        escape_html(err_body),
                    )
                },
                |_| {
                    mux::mux2_lazy(
                        error_card_mode == crate::ops::InlineErrorCardMode::RootAutoRecoveryPending,
                        (),
                        |_| {
                            let err_body =
                                error_text_opt.unwrap_or("任务执行中断，等待自动恢复。");
                            format!(
                                r#"<div class="v2-live-error-card is-auto-recovery" data-inline-error-task="{tid}" style="margin-top:6px;padding:8px 10px;border-radius:7px;background:var(--surface);border:1px solid var(--edge);"><div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:4px;">{}</div><div style="font-size:13px;line-height:1.45;color:var(--text);white-space:pre-wrap;overflow-wrap:anywhere;word-break:break-word;">{}</div><div style="font-size:12px;line-height:1.4;color:var(--text-muted);margin-top:4px;">项目有可用 Provider 时将自动恢复继续。</div><div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;"><button type="button" class="mini-pill-action" data-task-act="resume" data-tid="{tid}" style="background:var(--surface-raised);color:var(--text);border:1px solid var(--edge);border-radius:6px;padding:5px 10px;font-size:12px;font-weight:500;">立即重试</button><button type="button" class="mini-pill-action" data-drill-task="{tid}" style="background:var(--surface-raised);color:var(--text);border-radius:6px;padding:5px 10px;font-size:12px;">查看轨迹 ›</button></div></div>"#,
                                render_dot_label(DotSemantic::None, "等待自动恢复", true),
                                escape_html(err_body),
                            )
                        },
                        |_| {
                            let err_body = error_text_opt
                                .unwrap_or("任务执行失败，请查看轨迹了解详情。");
                            let retryable = task.error.as_ref().is_some_and(|e| e.retryable);
                            let recovery_hint = crate::ops::resolve_error_recovery_hint(
                                retryable,
                                recovery_class,
                            );
                            let badge_lbl = mux::mux2(is_failed, "执行失败", "任务受阻");
                            format!(
                                r#"<div class="v2-live-error-card" data-inline-error-task="{tid}" style="margin-top:6px;padding:8px 10px;border-radius:7px;background:var(--surface);border:1px solid var(--edge);"><div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:4px;">{}</div><div style="font-size:13px;line-height:1.45;color:var(--text);white-space:pre-wrap;overflow-wrap:anywhere;word-break:break-word;">{}</div><div style="font-size:12px;line-height:1.4;color:var(--text-muted);margin-top:4px;">{}</div><div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;"><button type="button" class="mini-pill-action" data-task-act="resume" data-tid="{tid}" style="background:var(--primary, var(--text));color:var(--on-primary, var(--bg));border-radius:6px;padding:5px 10px;font-size:12px;font-weight:600;">恢复继续</button><button type="button" class="mini-pill-action" data-drill-task="{tid}" style="background:var(--surface-raised);color:var(--text);border-radius:6px;padding:5px 10px;font-size:12px;">查看轨迹 ›</button></div></div>"#,
                                render_dot_label(DotSemantic::Abnormal, badge_lbl, true),
                                escape_html(err_body),
                                escape_html(recovery_hint),
                            )
                        },
                    )
                },
            )
        },
    );
    let stop_btn_html = mux::mux2_lazy(
        task.status.is_live(),
        (),
        |_| {
            format!(
                r#"<button type="button" class="v2-live-stop-link" data-task-act="stop" data-tid="{tid}" title="停止当前任务" aria-label="停止当前任务">停止</button>"#
            )
        },
        |_| String::new(),
    );
    let plan_card_html = render_live_plan_card_html(task, detail, vm.folds);
    let fold_key = format!("live_stream:{}", task.task_id);
    let is_open = vm.folds.is_open(&fold_key);
    let (toggle_lbl, chevron) = mux::mux2(is_open, ("收起", "▾"), ("展开", "▸"));
    let chev_open_cls = mux::mux2(is_open, " is-open", "");
    let thinking_live = thinking_active || streaming_reasoning;
    // Collapsed: only the single header line (latest command or latest thinking).
    // Expanded: full thinking stream, step history, and prose.
    let thinking_html = mux::mux2_lazy(
        thinking.is_empty() || !is_open,
        (),
        |_| String::new(),
        |_| render_live_thinking_block(task, thinking, thinking_active, thinking_live, is_open),
    );
    let body_html = mux::mux2_lazy(
        !is_open,
        (),
        |_| String::new(),
        |_| {
            let mut body = String::new();
            let steps_block = (!visible_steps.is_empty()).then(|| {
                let mut block = String::from(
                    r#"<div class="v2-live-stream-body v2-live-stream-tools-live"><div class="v2-live-stream-steps" data-live-autoscroll="1">"#,
                );
                for step in &visible_steps {
                    block.push_str(&render_live_turn_step_html(step));
                }
                block.push_str("</div></div>");
                block
            });
            body.extend(steps_block);
            body.extend((!prose.is_empty()).then(|| {
                format!(
                    r#"<div class="v2-live-stream-body v2-live-stream-prose-body"><div class="v2-live-stream-prose v2-live-prose md-prose">{}</div></div>"#,
                    render_safe_markdown_html(prose)
                )
            }));
            body
        },
    );
    let (_, role_badge) = resolve_task_role_badge(task);
    let role_pill = format!(
        r#"<span class="v2-live-inline-role">{}</span>"#,
        escape_html(role_badge)
    );
    let waiting_stage_label = vm
        .task_live_telemetry
        .get(&task.task_id)
        .map(|t| t.semantic_stage.trim())
        .filter(|s| !s.is_empty() && *s != "执行中" && *s != "running")
        .unwrap_or_else(|| session_task_status(vm, task));
    let status_pill = mux::priority_mux_lazy(
        (is_disconnected, vm, task, waiting_stage_label),
        [
            (
                is_abnormal || is_disconnected,
                |(disc, vm, task, _): (bool, &StreamCanvasViewModel<'_>, &TaskSnapshot, &str)| {
                    let lbl = mux::mux2(disc, "连接中断", session_task_status(vm, task));
                    format!(
                        r#"<span class="v2-live-inline-status is-alert">{}</span>"#,
                        escape_html(lbl)
                    )
                },
            ),
            (
                is_running,
                |_| String::from(r#"<span class="v2-live-inline-status is-live">运行中</span>"#),
            ),
            (
                is_waiting,
                |(_, _, _, stage): (bool, &StreamCanvasViewModel<'_>, &TaskSnapshot, &str)| {
                    format!(
                        r#"<span class="v2-live-inline-status is-wait">{}</span>"#,
                        escape_html(stage)
                    )
                },
            ),
        ],
        |_| String::new(),
    );
    let child_cls = mux::mux2(tree_depth > 0, " is-tree-child", "");
    let last_attr = mux::mux2(is_last_child, "true", "false");
    let has_kids_attr = mux::mux2(has_children, "true", "false");
    let tree_state = mux::mux2(is_abnormal, "alert", mux::mux2(is_running, "live", "wait"));
    let join_node_html = mux::mux2_lazy(
        tree_depth > 0,
        tree_state,
        |st| format!(r#"<span class="tree-join-node is-{st}" aria-hidden="true"></span>"#),
        |_| String::new(),
    );
    let origin_node_html = mux::mux2_lazy(
        has_children && tree_depth == 0,
        tree_state,
        |st| format!(r#"<span class="tree-origin-node is-{st}" aria-hidden="true"></span>"#),
        |_| String::new(),
    );
    let parent_crumb = mux::mux_opt_lazy(
        parent_title.filter(|_| tree_depth > 0),
        |pt| {
            format!(
                r#"<div class="v2-live-inline-parent-crumb">└ 隶属：{}</div>"#,
                escape_html(pt)
            )
        },
        String::new,
    );
    let effective_headline = mux::mux2_lazy(
        is_terminal && transient_err.is_none() && pending_ask.is_none(),
        (),
        |_| task_status_short_label(task).to_string(),
        |_| headline.clone(),
    );
    let tile_collapse_html = mux::mux2_lazy(
        show_tile_collapse_btn,
        (),
        |_| {
            format!(
                r#"<button type="button" class="v2-live-inline-collapse" data-toggle-fold="live_tile:{tid}" aria-expanded="true">收起 ▴</button>"#
            )
        },
        |_| String::new(),
    );
    format!(
        r#"<article class="stream-turn-block msg assistant v2-live-inline-turn{child_cls}" data-live-turn-task="{tid}" data-tree-depth="{tree_depth}" data-last-child="{last_attr}" data-has-tree-children="{has_kids_attr}" data-tree-state="{tree_state}">{join_node_html}{origin_node_html}{parent_crumb}<div class="v2-live-inline-head"><span class="{dot_cls}" aria-hidden="true"></span><span class="v2-live-inline-title">{title}</span>{status_pill}{role_pill}{stop_btn_html}{tile_collapse_html}<button type="button" class="v2-live-inline-drill" data-drill-task="{tid}">查看轨迹 ›</button></div><div class="v2-live-stream" data-live-stream-task="{tid}">{telemetry_html}{wait_banner_html}{plan_card_html}<button type="button" class="{}" data-toggle-fold="{}" aria-expanded="{is_open}"><span class="v2-live-stream-icon">{head_icon}</span><span class="{}">{}</span><span class="v2-live-stream-chevron{chev_open_cls}" aria-hidden="true"><span class="v2-fold-badge-lbl">{toggle_lbl}</span><span class="v2-fold-badge-arrow">{chevron}</span></span></button>{error_card_html}{pending_ask_html}{thinking_html}{body_html}</div></article>"#,
        head_visual.head_cls,
        escape_html(&fold_key),
        head_visual.title_cls,
        escape_html(&effective_headline),
    )
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveTaskPresentation {
    ForegroundExpanded,
    AttentionExpanded,
    HiddenDuringForeground,
    ExpandedFromTile,
    CompactTile,
}

#[derive(Debug, Clone, Copy)]
pub struct LiveTaskPresentationRule {
    pub is_foreground_main: Option<bool>,
    pub is_interactive_outputting: Option<bool>,
    pub needs_attention: Option<bool>,
    pub is_user_expanded: Option<bool>,
    pub mode: LiveTaskPresentation,
}

// @table:decisions object=UiV2LiveTaskPresentation kind=live_task_presentation module=borderless_stream_chip
pub const LIVE_TASK_PRESENTATION_TABLE: &[LiveTaskPresentationRule] = &[
    LiveTaskPresentationRule {
        is_foreground_main: Some(true),
        is_interactive_outputting: None,
        needs_attention: None,
        is_user_expanded: None,
        mode: LiveTaskPresentation::ForegroundExpanded,
    },
    LiveTaskPresentationRule {
        is_foreground_main: Some(false),
        is_interactive_outputting: None,
        needs_attention: Some(true),
        is_user_expanded: None,
        mode: LiveTaskPresentation::AttentionExpanded,
    },
    LiveTaskPresentationRule {
        is_foreground_main: Some(false),
        is_interactive_outputting: Some(true),
        needs_attention: Some(false),
        is_user_expanded: None,
        mode: LiveTaskPresentation::HiddenDuringForeground,
    },
    LiveTaskPresentationRule {
        is_foreground_main: Some(false),
        is_interactive_outputting: Some(false),
        needs_attention: Some(false),
        is_user_expanded: Some(true),
        mode: LiveTaskPresentation::ExpandedFromTile,
    },
    LiveTaskPresentationRule {
        is_foreground_main: Some(false),
        is_interactive_outputting: Some(false),
        needs_attention: Some(false),
        is_user_expanded: Some(false),
        mode: LiveTaskPresentation::CompactTile,
    },
];

pub fn resolve_live_task_presentation(
    is_foreground_main: bool,
    is_interactive_outputting: bool,
    needs_attention: bool,
    is_user_expanded: bool,
) -> LiveTaskPresentation {
    appsdk_table_engine::find_rule(LIVE_TASK_PRESENTATION_TABLE, |r| {
        r.is_foreground_main.is_none_or(|v| v == is_foreground_main)
            && r.is_interactive_outputting
                .is_none_or(|v| v == is_interactive_outputting)
            && r.needs_attention.is_none_or(|v| v == needs_attention)
            && r.is_user_expanded.is_none_or(|v| v == is_user_expanded)
    })
    .ok()
    .flatten()
    .map(|r| r.mode)
    .unwrap_or(LiveTaskPresentation::CompactTile)
}

fn is_interactive_session_role(agent_key: &str) -> bool {
    matches!(
        ha_types::ConsoleAgentRole::from_agent_key(agent_key),
        ha_types::ConsoleAgentRole::Ceo
            | ha_types::ConsoleAgentRole::Explicit
            | ha_types::ConsoleAgentRole::TechMaster
    )
}

fn is_memory_agent_task(task: &TaskSnapshot) -> bool {
    task.agent_key.as_deref().is_some_and(|k| {
        ha_types::ConsoleAgentRole::from_agent_key(k) == ha_types::ConsoleAgentRole::Memory
    }) || task.current_owner.as_deref().is_some_and(|k| {
        ha_types::ConsoleAgentRole::from_agent_key(k) == ha_types::ConsoleAgentRole::Memory
    })
}

fn is_foreground_interactive_task(vm: &StreamCanvasViewModel<'_>, task: &TaskSnapshot) -> bool {
    let active_actor = task
        .current_owner
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(task.agent_key.as_deref());
    let is_user_origin = task.creator_id.as_deref().map(str::trim).is_none_or(|c| {
        c.is_empty() || c.eq_ignore_ascii_case("user") || c.eq_ignore_ascii_case("human")
    });
    let active_sid = vm.active_session_id.trim();
    let same_session = active_sid.is_empty()
        || task
            .session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none_or(|sid| sid == active_sid);
    task.parent_task_id.is_none()
        && task.subagent_role.is_none()
        && is_user_origin
        && same_session
        && task.delivery_outcome != Some(ha_types::DeliveryOutcome::HandedOff)
        && session_task_is_working(vm, task)
        && active_actor
            .is_some_and(|k| k == vm.active_agent_key && is_interactive_session_role(k))
}

fn is_interactive_agent_outputting(
    vm: &StreamCanvasViewModel<'_>,
    _live_tasks: &[&TaskSnapshot],
) -> bool {
    let trailing_unanswered_user = vm.turns.last().is_some_and(|t| {
        t.turn_id.starts_with("turn-user-")
            && !t.user_prompt.trim().is_empty()
            && t.assistant_markdown.trim().is_empty()
            && t.conclusion_outcome.is_none()
            && t.pending_ask.is_none()
    });
    vm.pending_submission.is_some()
        || !vm.session_active_intakes.is_empty()
        || trailing_unanswered_user
}

fn live_task_needs_inline_attention(vm: &StreamCanvasViewModel<'_>, task: &TaskSnapshot) -> bool {
    let detail = vm.task_details.get(&task.task_id);
    let legacy_human_question = task.status == ha_types::TaskStatus::Waiting
        && !crate::ops::is_internal_agent_escalation(task)
        && task.pending_approval.is_none()
        && detail.is_some_and(|d| d.waiting_question.is_some());
    let has_human_todo = !is_memory_agent_task(task)
        && (crate::ops::is_human_decision_required(task) || legacy_human_question);
    let is_terminal_unrecovered_failure = !is_memory_agent_task(task)
        && !task.status.is_live()
        && (task.status == ha_types::TaskStatus::Failed
            || vm.task_anomalies.contains_key(&task.task_id));
    has_human_todo || is_terminal_unrecovered_failure
}

fn render_live_compact_tile_html(vm: &StreamCanvasViewModel<'_>, task: &TaskSnapshot) -> String {
    let tid = escape_html(&task.task_id);
    let detail = vm.task_details.get(&task.task_id);
    let is_memory = is_memory_agent_task(task);
    let is_running = session_task_is_working(vm, task);
    let is_waiting = session_task_is_waiting(vm, task);
    let is_abnormal = !is_memory
        && (task.status == ha_types::TaskStatus::Failed
            || (task.status == ha_types::TaskStatus::Blocked
                && crate::ops::is_human_decision_required(task)));
    let dot_cls = mux::priority_mux(
        [
            (is_memory, "v2-live-breathe-dot is-memory"),
            (is_abnormal, "v2-live-breathe-dot is-alert"),
            (is_running, "v2-live-breathe-dot"),
            (is_waiting, "v2-live-breathe-dot is-wait"),
        ],
        "v2-live-breathe-dot is-idle",
    );
    let state_mod = mux::priority_mux(
        [
            (is_memory, " is-memory"),
            (is_abnormal, " is-alert"),
            (is_running, " is-live"),
            (is_waiting, " is-wait"),
        ],
        "",
    );
    let title = mux::mux2_lazy(
        task.title.trim().is_empty(),
        (),
        |_| "执行中".to_string(),
        |_| escape_html(task.title.trim()),
    );
    let (_, role_badge) = resolve_task_role_badge(task);
    let task_steps_len = task
        .plan_steps
        .iter()
        .filter(|s| s.status != ha_types::PlanStepStatus::Removed)
        .count();
    let task_steps_done = task
        .plan_steps
        .iter()
        .filter(|s| {
            s.status != ha_types::PlanStepStatus::Removed
                && plan_step_visual_meta(crate::live_sync::plan_step_status_str(s.status)).is_done
        })
        .count();
    let detail_plan_steps: &[(String, String)] = detail
        .map(|d| d.plan_steps.as_slice())
        .unwrap_or(&[]);
    let (plan_done, plan_total) = mux::mux2_lazy(
        task_steps_len > 0,
        (),
        |_| (task_steps_done, task_steps_len),
        |_| {
            let total = detail_plan_steps
                .iter()
                .filter(|(st, _)| !st.eq_ignore_ascii_case("removed"))
                .count();
            let done = detail_plan_steps
                .iter()
                .filter(|(st, _)| {
                    !st.eq_ignore_ascii_case("removed") && plan_step_visual_meta(st).is_done
                })
                .count();
            (done, total)
        },
    );
    let step_count = vm
        .task_live_telemetry
        .get(&task.task_id)
        .map(|t| t.step_count)
        .filter(|&n| n > 0)
        .or_else(|| detail.map(|d| d.live_steps.len() as u64).filter(|&n| n > 0));
    let status_lbl = task_status_short_label(task);
    let (progress_lbl, fill_pct) = mux::mux2_lazy(
        plan_total > 0,
        (),
        |_| {
            let pct = plan_done.saturating_mul(100) / plan_total;
            (format!("{pct}%"), pct)
        },
        |_| {
            let lbl = mux::mux_opt_lazy(
                step_count,
                |n| format!("{n} 步"),
                || status_lbl.to_string(),
            );
            (lbl, 0usize)
        },
    );
    let activity_text = detail
        .and_then(|d| {
            d.live_steps
                .iter()
                .rev()
                .find(|s| s.status == "running")
                .map(|s| s.title.trim())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            task.plan_steps
                .iter()
                .find(|s| {
                    matches!(
                        s.status,
                        ha_types::PlanStepStatus::InProgress | ha_types::PlanStepStatus::Edited
                    )
                })
                .map(|s| s.title.trim())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            detail.and_then(|d| {
                d.plan_steps
                    .iter()
                    .find(|(st, _)| {
                        st.eq_ignore_ascii_case("in_progress")
                            || st.eq_ignore_ascii_case("running")
                    })
                    .map(|(_, t)| t.trim())
                    .filter(|s| !s.is_empty())
            })
        })
        .or_else(|| {
            detail.and_then(|d| {
                d.live_steps
                    .iter()
                    .rev()
                    .find(|s| !s.title.trim().is_empty())
                    .map(|s| s.title.trim())
            })
        })
        .or_else(|| {
            detail
                .map(|d| d.latest_headline.trim())
                .filter(|s| {
                    !s.is_empty()
                        && *s != "继续处理任务中"
                        && !s.starts_with("请求模型推理")
                })
        })
        .unwrap_or(status_lbl);
    let tele = vm.task_live_telemetry.get(&task.task_id);
    let waiting_activity = (is_waiting && !is_memory && !is_abnormal)
        .then(|| {
            tele.map(|t| {
                format_wait_countdown_and_detail(&t.wait_detail, &t.wait_fire_at, vm.now_ms)
            })
            .filter(|s| !s.is_empty())
        })
        .flatten();
    let effective_activity_text = waiting_activity.as_deref().unwrap_or(activity_text);
    let waiting_badge = mux::mux2_lazy(
        is_waiting && !is_memory && !is_abnormal,
        (vm, task, tele),
        |(vm, task, tele)| {
            let lbl = tele
                .map(|t| t.semantic_stage.trim())
                .filter(|s| !s.is_empty() && *s != "执行中" && *s != "running" && *s != "运行中")
                .unwrap_or_else(|| {
                    let st = session_task_status(vm, task);
                    mux::mux2(st == "运行中", "等待中", st)
                });
            format!(
                r#"<span class="v2-live-inline-status is-wait">{}</span>"#,
                escape_html(lbl)
            )
        },
        |_| String::new(),
    );
    let capsule_telemetry_html = render_task_telemetry_row_html(task, tele, detail, false, true);
    format!(
        r#"<button type="button" class="v2-live-tile v2-live-capsule-row{state_mod}" data-toggle-fold="live_tile:{tid}" data-live-tile-task="{tid}" aria-expanded="false"><span class="v2-live-capsule-main"><span class="v2-live-capsule-pill"><span class="v2-live-capsule-fill" style="width:{fill_pct}%" aria-hidden="true"></span><span class="v2-live-capsule-content"><span class="{dot_cls}" aria-hidden="true"></span><span class="v2-live-tile-title">{title}</span><span class="v2-live-tile-progress tabular">{}</span></span></span><span class="v2-live-capsule-activity">{}</span>{waiting_badge}<span class="v2-live-tile-role">{}</span><span class="v2-live-tile-expand" aria-hidden="true">▸</span></span>{capsule_telemetry_html}</button>"#,
        escape_html(&progress_lbl),
        escape_html(effective_activity_text),
        escape_html(role_badge),
    )
}

fn format_wait_countdown_and_detail(wait_detail: &str, wait_fire_at: &str, now_ms: i64) -> String {
    let detail = wait_detail.trim();
    let fire_hint = (now_ms > 0)
        .then(|| crate::store::UiV2AppStore::parse_timestamp_ms(wait_fire_at.trim()))
        .flatten()
        .map(|fire_ms| {
            let rem_secs = (fire_ms - now_ms) / 1000;
            mux::priority_mux_lazy(
                rem_secs,
                [
                    (rem_secs > 3600, |r: i64| {
                        format!("约 {} 小时 {} 分钟后触发", r / 3600, (r % 3600) / 60)
                    }),
                    (rem_secs >= 60, |r: i64| {
                        format!("约 {} 分钟后触发", (r + 30) / 60)
                    }),
                    (rem_secs > 0, |r: i64| format!("约 {r} 秒后触发")),
                ],
                |_| String::from("已到触发时间，等待调度唤醒"),
            )
        });
    mux::priority_mux_lazy(
        (fire_hint.as_deref(), detail),
        [
            (
                fire_hint.is_some() && !detail.is_empty(),
                |(h, d): (Option<&str>, &str)| format!("{} · {d}", h.unwrap_or("")),
            ),
            (fire_hint.is_some(), |(h, _): (Option<&str>, &str)| {
                h.unwrap_or("").to_string()
            }),
            (!detail.is_empty(), |(_, d): (Option<&str>, &str)| {
                d.to_string()
            }),
        ],
        |_| String::new(),
    )
}

fn render_active_live_inline_turns(vm: &StreamCanvasViewModel<'_>) -> String {
    let tasks: &[&TaskSnapshot] = mux::mux2_lazy(
        vm.scene == PrimaryScene::CeoOriginHome,
        (),
        |_| vm.ceo_global_active_tasks.as_slice(),
        |_| {
            mux::mux2_lazy(
                vm.scene == PrimaryScene::ProjectExplicitSession,
                (),
                |_| vm.project_active_tasks.as_slice(),
                |_| &[][..],
            )
        },
    );
    let mut live: Vec<&TaskSnapshot> = tasks
        .iter()
        .copied()
        .filter(|task| !task.archived && task.status.is_live())
        .collect();
    let latest_succeeded_ts = vm
        .session_worker_tasks
        .iter()
        .copied()
        .filter(|t| !t.archived && t.status == ha_types::TaskStatus::Succeeded)
        .map(|t| t.updated_at.as_str())
        .max();
    let latest_failed_inline = vm
        .session_worker_tasks
        .iter()
        .copied()
        .filter(|t| {
            let has_anomaly = vm.task_anomalies.contains_key(&t.task_id);
            let is_failed_or_blocked = matches!(
                t.status,
                ha_types::TaskStatus::Failed | ha_types::TaskStatus::Blocked
            );
            let not_closed_history = t.stage != Some(ha_types::TaskStage::Closed)
                || t.error.is_some()
                || has_anomaly;
            let not_superseded = has_anomaly
                || latest_succeeded_ts.is_none_or(|succ_ts| t.updated_at.as_str() >= succ_ts);
            !t.archived
                && t.parent_task_id.is_none()
                && !live.iter().any(|l| l.task_id == t.task_id)
                && (has_anomaly || (is_failed_or_blocked && not_closed_history))
                && not_superseded
        })
        .max_by(|a, b| {
            a.updated_at
                .cmp(&b.updated_at)
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
    ha_types::circuit_ops::on_some(latest_failed_inline, |failed_task| {
        live.push(failed_task);
    });
    let is_outputting = is_interactive_agent_outputting(vm, &live);
    let trees = build_session_hierarchy_trees(vm, &live);
    mux::mux2_lazy(
        live.is_empty(),
        (),
        |_| String::new(),
        |_| {
            let mut ordered: Vec<(&TaskSnapshot, usize, Option<&str>, bool, bool)> = Vec::new();
            for root in &trees {
                mux::mux2_lazy(
                    root.is_external_anchor,
                    &mut ordered,
                    |out| {
                        let c_len = root.children.len();
                        for (i, child) in root.children.iter().enumerate() {
                            out.push((
                                child.task,
                                1,
                                Some(root.task.title.trim()),
                                i + 1 == c_len,
                                !child.children.is_empty(),
                            ));
                        }
                    },
                    |out| {
                        out.push((root.task, 0, None, true, !root.children.is_empty()));
                        let c_len = root.children.len();
                        for (i, child) in root.children.iter().enumerate() {
                            let mut stack = vec![(
                                child,
                                1usize,
                                Some(root.task.title.trim()),
                                i + 1 == c_len,
                            )];
                            while let Some((node, depth, ptitle, is_last)) = stack.pop() {
                                out.push((
                                    node.task,
                                    depth,
                                    ptitle,
                                    is_last,
                                    !node.children.is_empty(),
                                ));
                                let sub_len = node.children.len();
                                for (j, sub) in node.children.iter().enumerate().rev() {
                                    stack.push((
                                        sub,
                                        depth + 1,
                                        Some(node.task.title.trim()),
                                        j + 1 == sub_len,
                                    ));
                                }
                            }
                        }
                    },
                );
            }
            let max_tiles = 12usize;
            let (
                foreground_cards,
                tile_items,
                expanded_from_tiles,
                all_working,
                all_standby,
                all_timer,
                tile_working,
                tile_standby,
                tile_timer,
            ) = ordered.into_iter().fold(
                (
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    0usize,
                    0usize,
                    0usize,
                    0usize,
                    0usize,
                    0usize,
                ),
                |(
                    mut fg,
                    mut tiles,
                    mut exp,
                    mut all_w,
                    mut all_sb,
                    mut all_tmr,
                    mut tile_w,
                    mut tile_sb,
                    mut tile_tmr,
                ),
                 (task, depth, ptitle, is_last, has_kids)| {
                    let is_fg = is_foreground_interactive_task(vm, task);
                    let needs_attn = live_task_needs_inline_attention(vm, task);
                    let is_user_expanded = vm.folds.is_open(&format!("live_tile:{}", task.task_id))
                        || vm.folds.is_open(&format!("live_stream:{}", task.task_id));
                    let mode = resolve_live_task_presentation(
                        is_fg,
                        is_outputting,
                        needs_attn,
                        is_user_expanded,
                    );
                    let task_w = session_task_is_working(vm, task);
                    let task_wt = session_task_is_waiting(vm, task);
                    let task_tmr = task_wt
                        && vm.task_live_telemetry.get(&task.task_id).is_some_and(|tele| {
                            tele.waiting_on_timer
                                || !tele.wait_fire_at.trim().is_empty()
                                || tele.semantic_stage.trim() == "等待定时唤醒"
                        });
                    let task_sb = task_wt && !task_tmr && !needs_attn;
                    let is_shown = mode != LiveTaskPresentation::HiddenDuringForeground;
                    all_w += usize::from(is_shown && task_w);
                    all_sb += usize::from(is_shown && task_sb);
                    all_tmr += usize::from(is_shown && task_tmr);
                    let is_tile = mode == LiveTaskPresentation::CompactTile;
                    tile_w += usize::from(is_tile && task_w);
                    tile_sb += usize::from(is_tile && task_sb);
                    tile_tmr += usize::from(is_tile && task_tmr);
                    let show_fg = matches!(
                        mode,
                        LiveTaskPresentation::ForegroundExpanded
                            | LiveTaskPresentation::AttentionExpanded
                    );
                    fg.extend(show_fg.then(|| {
                        render_live_inline_turn_html(
                            vm, task, depth, ptitle, is_last, has_kids, false,
                        )
                    }));
                    tiles.extend(is_tile.then(|| render_live_compact_tile_html(vm, task)));
                    exp.extend(
                        (mode == LiveTaskPresentation::ExpandedFromTile).then(|| {
                            render_live_inline_turn_html(
                                vm, task, depth, ptitle, is_last, has_kids, true,
                            )
                        }),
                    );
                    (
                        fg, tiles, exp, all_w, all_sb, all_tmr, tile_w, tile_sb, tile_tmr,
                    )
                },
            );
            let section_head_html = mux::mux2_lazy(
                foreground_cards.is_empty()
                    && tile_items.is_empty()
                    && expanded_from_tiles.is_empty(),
                (all_working, all_standby, all_timer),
                |_| String::new(),
                |(all_w, all_sb, all_tmr)| {
                    mux::priority_mux_lazy(
                        (all_w, all_sb, all_tmr),
                        [
                            (
                                all_w > 0 && all_sb > 0 && all_tmr > 0,
                                |(w, sb, tmr)| {
                                    format!(
                                        r#"<div class="v2-live-section-head"><span class="dot live" aria-hidden="true"></span><span>进行中（{w}）· 后台待命（{sb}）· 定时（{tmr}）</span></div>"#
                                    )
                                },
                            ),
                            (
                                all_w > 0 && all_sb > 0,
                                |(w, sb, _)| {
                                    format!(
                                        r#"<div class="v2-live-section-head"><span class="dot live" aria-hidden="true"></span><span>进行中（{w}）· 后台待命（{sb}）</span></div>"#
                                    )
                                },
                            ),
                            (
                                all_w > 0 && all_tmr > 0,
                                |(w, _, tmr)| {
                                    format!(
                                        r#"<div class="v2-live-section-head"><span class="dot live" aria-hidden="true"></span><span>进行中（{w}）· 定时（{tmr}）</span></div>"#
                                    )
                                },
                            ),
                            (
                                all_w > 0,
                                |(w, _, _)| {
                                    format!(
                                        r#"<div class="v2-live-section-head"><span class="dot live" aria-hidden="true"></span><span>进行中（{w}）</span></div>"#
                                    )
                                },
                            ),
                            (
                                all_sb > 0 && all_tmr > 0,
                                |(_, sb, tmr)| {
                                    format!(
                                        r#"<div class="v2-live-section-head"><span class="dot wait" aria-hidden="true"></span><span>后台待命（{sb}）· 定时（{tmr}）</span></div>"#
                                    )
                                },
                            ),
                            (
                                all_sb > 0,
                                |(_, sb, _)| {
                                    format!(
                                        r#"<div class="v2-live-section-head"><span class="dot wait" aria-hidden="true"></span><span>后台待命（{sb}）</span></div>"#
                                    )
                                },
                            ),
                            (
                                all_tmr > 0,
                                |(_, _, tmr)| {
                                    format!(
                                        r#"<div class="v2-live-section-head"><span class="dot wait" aria-hidden="true"></span><span>定时（{tmr}）</span></div>"#
                                    )
                                },
                            ),
                        ],
                        |_| String::from(r#"<div class="v2-live-section-head"><span class="dot alert" aria-hidden="true"></span><span>人工待办</span></div>"#),
                    )
                },
            );
            let mut html = format!("{section_head_html}{}", foreground_cards.join(""));
            let tile_total = tile_items.len();
            let has_dock = tile_total > 0 || !expanded_from_tiles.is_empty();
            html.push_str(&mux::mux2_lazy(
                has_dock,
                (),
                |_| {
                    let tiles_html = mux::mux2_lazy(
                        tile_total > 0,
                        (),
                        |_| {
                            let summary_text = mux::priority_mux_lazy(
                                (tile_working, tile_standby, tile_timer, tile_total),
                                [
                                    (
                                        tile_working > 0 && tile_standby > 0 && tile_timer > 0,
                                        |(tw, tsb, ttmr, _)| format!("后台并行 {tw} · 后台待命 {tsb} · 定时 {ttmr} · 点击胶囊查看详情"),
                                    ),
                                    (
                                        tile_working > 0 && tile_standby > 0,
                                        |(tw, tsb, _, _)| format!("后台并行 {tw} · 后台待命 {tsb} · 点击胶囊查看详情"),
                                    ),
                                    (
                                        tile_working > 0 && tile_timer > 0,
                                        |(tw, _, ttmr, _)| format!("后台并行 {tw} · 定时 {ttmr} · 点击胶囊查看详情"),
                                    ),
                                    (
                                        tile_working == 0 && tile_standby > 0 && tile_timer > 0,
                                        |(_, tsb, ttmr, _)| format!("后台待命 {tsb} · 定时 {ttmr} · 点击胶囊查看详情"),
                                    ),
                                    (
                                        tile_working == 0 && tile_standby > 0,
                                        |(_, tsb, _, _)| format!("后台待命 {tsb} 个任务 · 点击胶囊查看详情"),
                                    ),
                                    (
                                        tile_working == 0 && tile_timer > 0,
                                        |(_, _, ttmr, _)| format!("定时待唤醒 {ttmr} 个任务 · 点击胶囊查看详情"),
                                    ),
                                    (
                                        tile_total > 1,
                                        |(_, _, _, tot)| format!("正在并行执行 {tot} 个任务 · 点击胶囊查看详情"),
                                    ),
                                ],
                                |_| "后台任务进行中 · 点击胶囊查看详情".to_string(),
                            );
                            let grid_items = tile_items.into_iter().take(max_tiles).collect::<Vec<_>>().join("");
                            let overflow = mux::mux2_lazy(
                                tile_total > max_tiles,
                                (),
                                |_| format!(r#"<button type="button" class="v2-live-inline-more-btn" data-session-subview="workers">查看全部 {tile_total} 个进行中任务 ›</button>"#),
                                |_| String::new(),
                            );
                            format!(r#"<div class="v2-live-capsule-summary">{summary_text}</div><div class="v2-live-tile-grid v2-live-capsule-list">{grid_items}</div>{overflow}"#)
                        },
                        |_| String::new(),
                    );
                    let expanded_html = expanded_from_tiles.join("");
                    format!(
                        r#"<section class="v2-live-tile-dock" data-live-tile-dock="bottom" aria-label="进行中的任务">{tiles_html}{expanded_html}</section>"#
                    )
                },
                |_| String::new(),
            ));
            html
        },
    )
}

#[derive(Debug, Clone, Copy)]
pub struct CompactCardStatusVisualRule {
    pub is_attention: Option<bool>,
    pub is_alert_dot: Option<bool>,
    pub is_live_dot: Option<bool>,
    pub is_actively_handling: Option<bool>,
    pub state_mod: &'static str,
    pub dot_sem: DotSemantic,
    pub edge_cls: &'static str,
    pub always_scroll: bool,
    pub priority_tier: u8,
    pub dot_cls_override: Option<&'static str>,
    pub status_label_override: Option<&'static str>,
}

// @table:decisions object=UiV2CompactCardStatus kind=compact_card_visual module=borderless_stream_chip
pub const COMPACT_CARD_STATUS_VISUAL_TABLE: &[CompactCardStatusVisualRule] = &[
    CompactCardStatusVisualRule {
        is_attention: Some(true),
        is_alert_dot: None,
        is_live_dot: None,
        is_actively_handling: Some(true),
        state_mod: " is-alert is-live",
        dot_sem: DotSemantic::Abnormal,
        edge_cls: "edge-alert",
        always_scroll: true,
        priority_tier: 0,
        dot_cls_override: Some("alert is-pulsing"),
        status_label_override: Some("异常处理中"),
    },
    CompactCardStatusVisualRule {
        is_attention: Some(true),
        is_alert_dot: None,
        is_live_dot: None,
        is_actively_handling: Some(false),
        state_mod: " is-alert",
        dot_sem: DotSemantic::Abnormal,
        edge_cls: "edge-alert",
        always_scroll: false,
        priority_tier: 0,
        dot_cls_override: None,
        status_label_override: None,
    },
    CompactCardStatusVisualRule {
        is_attention: Some(false),
        is_alert_dot: Some(true),
        is_live_dot: None,
        is_actively_handling: Some(true),
        state_mod: " is-alert is-live",
        dot_sem: DotSemantic::Abnormal,
        edge_cls: "edge-alert",
        always_scroll: true,
        priority_tier: 0,
        dot_cls_override: Some("alert is-pulsing"),
        status_label_override: Some("异常处理中"),
    },
    CompactCardStatusVisualRule {
        is_attention: Some(false),
        is_alert_dot: Some(true),
        is_live_dot: None,
        is_actively_handling: Some(false),
        state_mod: " is-alert",
        dot_sem: DotSemantic::Abnormal,
        edge_cls: "edge-alert",
        always_scroll: false,
        priority_tier: 0,
        dot_cls_override: None,
        status_label_override: None,
    },
    CompactCardStatusVisualRule {
        is_attention: Some(false),
        is_alert_dot: Some(false),
        is_live_dot: Some(true),
        is_actively_handling: None,
        state_mod: " is-live",
        dot_sem: DotSemantic::Normal,
        edge_cls: "edge-live",
        always_scroll: true,
        priority_tier: 1,
        dot_cls_override: Some("live"),
        status_label_override: None,
    },
    CompactCardStatusVisualRule {
        is_attention: Some(false),
        is_alert_dot: Some(false),
        is_live_dot: Some(false),
        is_actively_handling: Some(true),
        state_mod: " is-live",
        dot_sem: DotSemantic::Normal,
        edge_cls: "edge-live",
        always_scroll: true,
        priority_tier: 1,
        dot_cls_override: Some("live"),
        status_label_override: Some("运行中"),
    },
    CompactCardStatusVisualRule {
        is_attention: Some(false),
        is_alert_dot: Some(false),
        is_live_dot: Some(false),
        is_actively_handling: Some(false),
        state_mod: "",
        dot_sem: DotSemantic::None,
        edge_cls: "edge-wait",
        always_scroll: false,
        priority_tier: 2,
        dot_cls_override: None,
        status_label_override: None,
    },
];

pub fn resolve_compact_card_status_visual(
    is_attention: bool,
    dot_cls: &str,
    is_actively_handling: bool,
) -> &'static CompactCardStatusVisualRule {
    let is_alert_dot = dot_cls == "alert";
    let is_live_dot = dot_cls == "live";
    appsdk_table_engine::find_rule(COMPACT_CARD_STATUS_VISUAL_TABLE, |r| {
        r.is_attention.is_none_or(|v| v == is_attention)
            && r.is_alert_dot.is_none_or(|v| v == is_alert_dot)
            && r.is_live_dot.is_none_or(|v| v == is_live_dot)
            && r.is_actively_handling
                .is_none_or(|v| v == is_actively_handling)
    })
    .ok()
    .flatten()
    .unwrap_or(&COMPACT_CARD_STATUS_VISUAL_TABLE[6])
}

pub const COMPACT_CARD_SCROLL_MIN_CHARS: usize = 16;

// @table:decisions object=UiV2CompactCardScroll kind=compact_card_scroll module=borderless_stream_chip
pub const COMPACT_CARD_SCROLL_CLASS_TABLE: &[(bool, &'static str)] = &[
    (true, " is-scrolling"),
    (false, ""),
];

pub fn resolve_compact_card_scroll_class(should_scroll: bool) -> &'static str {
    appsdk_table_engine::find_rule(COMPACT_CARD_SCROLL_CLASS_TABLE, |r| {
        r.0 == should_scroll
    })
    .ok()
    .flatten()
    .map(|r| r.1)
    .unwrap_or("")
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactChildBadgeKind {
    Hidden,
    DispatchedWithRunning,
    DispatchedIdle,
}

#[derive(Debug, Clone, Copy)]
pub struct CompactCardChildBadgeRule {
    pub has_children: Option<bool>,
    pub has_running_children: Option<bool>,
    pub kind: CompactChildBadgeKind,
}

// @table:decisions object=UiV2CompactCardChildBadge kind=compact_card_child_badge module=borderless_stream_chip
pub const COMPACT_CARD_CHILD_BADGE_TABLE: &[CompactCardChildBadgeRule] = &[
    CompactCardChildBadgeRule {
        has_children: Some(false),
        has_running_children: None,
        kind: CompactChildBadgeKind::Hidden,
    },
    CompactCardChildBadgeRule {
        has_children: Some(true),
        has_running_children: Some(true),
        kind: CompactChildBadgeKind::DispatchedWithRunning,
    },
    CompactCardChildBadgeRule {
        has_children: Some(true),
        has_running_children: Some(false),
        kind: CompactChildBadgeKind::DispatchedIdle,
    },
];

pub fn resolve_compact_card_child_badge(
    total_children: usize,
    running_children: usize,
) -> Option<String> {
    let has_children = total_children > 0;
    let has_running = running_children > 0;
    let kind = appsdk_table_engine::find_rule(COMPACT_CARD_CHILD_BADGE_TABLE, |r| {
        r.has_children.is_none_or(|v| v == has_children)
            && r.has_running_children.is_none_or(|v| v == has_running)
    })
    .ok()
    .flatten()
    .map(|r| r.kind)
    .unwrap_or(CompactChildBadgeKind::Hidden);
    mux::mux2_owned(
        kind == CompactChildBadgeKind::Hidden,
        None,
        mux::mux2_owned(
            kind == CompactChildBadgeKind::DispatchedWithRunning,
            Some(format!("派发 {total_children} · 运行 {running_children}")),
            Some(format!("派发 {total_children}")),
        ),
    )
}

pub const COMPACT_CARD_MAX_VISIBLE: usize = 16;

fn is_task_descendant_of(
    candidate_id: &str,
    ancestor_id: &str,
    parent_map: &std::collections::BTreeMap<&str, Option<&str>>,
) -> bool {
    std::iter::successors(
        parent_map.get(candidate_id).copied().flatten(),
        |pid| parent_map.get(*pid).copied().flatten(),
    )
    .take(17)
    .any(|pid| pid == ancestor_id)
}

fn build_parent_map<'a>(
    tasks: &[&'a TaskSnapshot],
) -> std::collections::BTreeMap<&'a str, Option<&'a str>> {
    tasks
        .iter()
        .copied()
        .map(|t| (t.task_id.as_str(), t.parent_task_id.as_deref()))
        .collect()
}

fn build_children_map<'a>(
    tasks: &[&'a TaskSnapshot],
    id_set: &std::collections::BTreeSet<&'a str>,
) -> std::collections::BTreeMap<&'a str, Vec<&'a TaskSnapshot>> {
    tasks.iter().copied().fold(
        std::collections::BTreeMap::<&'a str, Vec<&'a TaskSnapshot>>::new(),
        |mut map, t| {
            let valid_parent = t
                .parent_task_id
                .as_deref()
                .filter(|pid| *pid != t.task_id.as_str() && id_set.contains(pid));
            mux::mux_opt_lazy(
                valid_parent,
                |pid| {
                    map.entry(pid).or_default().push(t);
                },
                || {},
            );
            map
        },
    )
}

fn collect_tree_order<'a>(
    node: &'a TaskSnapshot,
    children_map: &std::collections::BTreeMap<&'a str, Vec<&'a TaskSnapshot>>,
    visited: &mut std::collections::BTreeSet<&'a str>,
    out: &mut Vec<&'a TaskSnapshot>,
) {
    let inserted = visited.insert(node.task_id.as_str());
    mux::mux2_lazy(
        inserted,
        (visited, out),
        |(visited, out)| {
            out.push(node);
            mux::mux_opt_lazy(
                children_map.get(node.task_id.as_str()),
                |kids| {
                    kids.iter().copied().for_each(|kid| {
                        collect_tree_order(kid, children_map, visited, out);
                    });
                },
                || {},
            );
        },
        |_| {},
    );
}

fn select_compact_live_task_cards_nonempty<'a>(
    tasks: &[&'a TaskSnapshot],
    runtime_map: &std::collections::BTreeMap<String, ha_types::AgentRuntimeStatus>,
) -> (Vec<&'a TaskSnapshot>, usize) {
    let mut sorted: Vec<&'a TaskSnapshot> = tasks.to_vec();
    let rank_parent_map = build_parent_map(&sorted);
    sorted.sort_by(|a, b| {
        let rank = |t: &'a TaskSnapshot| {
            let is_attn = ui_task_needs_human_attention(t);
            let rt = runtime_map.get(&t.task_id).copied();
            let dot_cls = task_effective_dot_css_class(t, rt);
            let (_, live_desc) =
                compute_live_descendant_counts(&t.task_id, tasks, &rank_parent_map, runtime_map);
            let is_handling = is_task_runtime_actively_working(t, rt) || live_desc > 0;
            let status_rule = resolve_compact_card_status_visual(is_attn, dot_cls, is_handling);
            let role_rule = resolve_task_cartoon_role_rule(t);
            (
                status_rule.priority_tier,
                role_rule.role_rank_tier,
                std::cmp::Reverse(t.updated_at.as_str()),
                t.task_id.as_str(),
            )
        };
        rank(a).cmp(&rank(b))
    });
    let id_set: std::collections::BTreeSet<&'a str> =
        sorted.iter().map(|t| t.task_id.as_str()).collect();
    let children_map = build_children_map(&sorted, &id_set);
    let roots: Vec<&'a TaskSnapshot> = sorted
        .iter()
        .copied()
        .filter(|t| {
            t.parent_task_id
                .as_deref()
                .is_none_or(|pid| pid == t.task_id.as_str() || !id_set.contains(pid))
        })
        .collect();
    let ordered_roots = mux::mux2_lazy(
        roots.is_empty(),
        roots,
        |_| vec![sorted[0]],
        |r| r,
    );
    let mut visited = std::collections::BTreeSet::new();
    let mut ordered = Vec::with_capacity(sorted.len());
    ordered_roots.iter().copied().for_each(|r| {
        collect_tree_order(r, &children_map, &mut visited, &mut ordered);
    });
    sorted.iter().copied().for_each(|t| {
        collect_tree_order(t, &children_map, &mut visited, &mut ordered);
    });
    let picked: Vec<&'a TaskSnapshot> = ordered
        .into_iter()
        .take(COMPACT_CARD_MAX_VISIBLE)
        .collect();
    let overflow = sorted.len().saturating_sub(picked.len());
    (picked, overflow)
}

pub(crate) fn select_compact_live_task_cards<'a>(
    tasks: &[&'a TaskSnapshot],
    runtime_map: &std::collections::BTreeMap<String, ha_types::AgentRuntimeStatus>,
) -> (Vec<&'a TaskSnapshot>, usize) {
    mux::mux2_lazy(
        tasks.is_empty(),
        (),
        |_| (Vec::new(), 0),
        |_| select_compact_live_task_cards_nonempty(tasks, runtime_map),
    )
}

fn compute_live_descendant_counts(
    parent_id: &str,
    tasks: &[&TaskSnapshot],
    parent_map: &std::collections::BTreeMap<&str, Option<&str>>,
    runtime_map: &std::collections::BTreeMap<String, ha_types::AgentRuntimeStatus>,
) -> (usize, usize) {
    let descendants: Vec<&TaskSnapshot> = tasks
        .iter()
        .copied()
        .filter(|t| {
            t.task_id != parent_id
                && is_task_descendant_of(t.task_id.as_str(), parent_id, parent_map)
        })
        .collect();
    let total = descendants.len();
    let running = descendants
        .iter()
        .filter(|t| {
            let rt = runtime_map.get(&t.task_id).copied();
            task_effective_dot_css_class(t, rt) == "live"
        })
        .count();
    (total, running)
}

fn render_intake_rows(vm: &StreamCanvasViewModel<'_>) -> String {
    let mut out = String::new();
    for intake in &vm.session_active_intakes {
        let label = intake_stage_label(&intake.stage);
        let attempt_html = mux::mux2_lazy(intake.attempt > 1, intake.attempt, |attempt| format!(r#"<span class="v2-live-meta-item">第 {attempt} 次尝试</span>"#), |_| String::new());
        let timer_html = mux::mux2_lazy(
            intake.started_at.is_empty(),
            &intake.started_at,
            |_| String::new(),
            |started_at| {
                format!(
                    r#"<span class="v2-live-meta-item" data-live-started-at="{}">0s</span>"#,
                    escape_html(started_at)
                )
            },
        );
        let preview_html = mux::mux2_lazy(
            intake.preview_text.is_empty(),
            &intake.preview_text,
            |_| String::new(),
            |preview_text| {
                format!(
                    r#"<div class="v2-live-intake-preview">{}</div>"#,
                    escape_html(preview_text)
                )
            },
        );
        let err_html = mux::mux_opt_lazy(
            intake.error.as_ref().filter(|e| !e.trim().is_empty()),
            |e| format!(r#"<div class="v2-live-intake-err">{}</div>"#, escape_html(e)),
            String::new,
        );
        out.push_str(&format!(
            r#"<div class="v2-live-intake-row" data-intake-id="{}"><div class="v2-live-head-row"><span class="v2-live-head-left"><span class="v2-live-breathe-dot" aria-hidden="true"></span><span class="v2-live-headline is-active">{label}</span>{attempt_html}</span><span class="v2-live-head-right">{timer_html}<button type="button" class="v2-live-stop-link" data-bop="intake:{}:stop">停止</button></span></div>{preview_html}{err_html}</div>"#,
            escape_html(&intake.request_id),
            escape_html(&intake.request_id)
        ));
    }
    out
}

fn render_pending_submission_row(vm: &StreamCanvasViewModel<'_>) -> String {
    mux::mux_opt_lazy(
        vm.pending_submission,
        |pend| {
            let spinner = render_live_step_svg("spinner", true);
            format!(
                r#"<div class="v2-live-intake-row"><div class="v2-live-head-row"><span class="v2-live-head-left"><span class="v2-live-breathe-dot" aria-hidden="true"></span><span class="v2-live-stream-icon">{spinner}</span><span class="v2-live-stream-title is-shimmer">正在发送并等待响应…</span></span><span class="v2-live-head-right"><button type="button" class="v2-live-stop-link" data-bop="runtime:{}:stop_agent">停止</button></span></div><div class="v2-live-intake-preview">{}</div></div>"#,
                escape_html(vm.active_agent_key),
                escape_html(&pend.text)
            )
        },
        String::new,
    )
}

fn render_bottom_live_run_zone(vm: &StreamCanvasViewModel<'_>) -> String {
    let has_content = vm.pending_submission.is_some()
        || !vm.session_active_intakes.is_empty();
    mux::mux2_lazy(has_content, (), |_| {
            let mut out = String::from(r#"<section class="v2-live-zone" aria-label="实时运行状态">"#);
            out.push_str(&mux::mux2_lazy(
                vm.session_active_intakes.is_empty(),
                (),
                |_| render_pending_submission_row(vm),
                |_| render_intake_rows(vm),
            ));
            out.push_str("</section>");
            out
        }, |_| String::new())
}

fn render_drill_task_header_block(
    task: &TaskSnapshot,
    vm: &StreamCanvasViewModel<'_>,
) -> String {
    let dot_cls = task_dot_css_class(task);
    let status_lbl = task_status_short_label(task);
    let mut out = format!(
        r#"<div class="chain-box">{}</div><div class="group-box" style="padding:12px 14px;margin-bottom:10px;"><div style="display:flex;align-items:center;justify-content:space-between;gap:8px;"><span style="display:inline-flex;align-items:center;gap:7px;min-width:0;"><span class="dot {dot_cls}"></span><span class="role-tag">{}</span><strong style="color:var(--text);font-size:13.5px;">{}</strong></span><span class="node-state">{}</span></div></div>"#,
        render_execution_chain_svg(task, &vm.drill_role_label),
        escape_html(&vm.drill_role_label),
        escape_html(&task.title),
        escape_html(status_lbl),
    );
    let approval_html = mux::mux_opt_lazy(
        task.pending_approval.as_ref(),
        |ap| {
            let kind_lbl = mux::mux2(
                ap.kind == ha_types::ApprovalKind::Permission,
                "权限审批",
                "请示裁决",
            );
            format!(
                r#"<div class="group-box drill-pending-approval" style="padding:12px 14px;margin-bottom:10px;border-color:color-mix(in srgb, var(--status-waiting) 42%, transparent);"><div style="display:flex;align-items:center;gap:7px;color:var(--status-waiting);font-size:12px;font-weight:650;"><span class="status-dot is-prob" aria-hidden="true"></span><span>{kind_lbl}</span></div><div style="color:var(--text);font-size:13px;line-height:1.6;margin-top:6px;">{}</div><div style="color:var(--text-muted);font-size:11.5px;margin-top:5px;">{}</div></div>"#,
                escape_html(ap.reason.trim()),
                escape_html(ap.requested_by.trim()),
            )
        },
        String::new,
    );
    out.push_str(&approval_html);
    let detail_has_question = vm
        .drill_detail
        .and_then(|d| d.waiting_question.as_ref())
        .is_some();
    let ask_html = mux::mux_opt_lazy(
        task.pending_ask.as_ref().filter(|_| !detail_has_question),
        |ask| {
            format!(
                r#"<div class="group-box drill-pending-ask" style="padding:12px 14px;margin-bottom:10px;border-color:color-mix(in srgb, var(--status-info) 42%, transparent);"><div style="display:flex;align-items:center;gap:7px;color:var(--status-info);font-size:12px;font-weight:650;"><span class="status-dot is-prob" aria-hidden="true"></span><span>待回答</span></div><div style="color:var(--text);font-size:13px;line-height:1.6;margin-top:6px;">{}</div></div>"#,
                escape_html(ask.question.trim()),
            )
        },
        String::new,
    );
    out.push_str(&ask_html);
    out.push_str(&render_live_turn_block_html(
        task,
        vm.task_live_telemetry.get(&task.task_id),
        vm.drill_detail,
        vm.folds,
    ));
    for rcpt in &task.review_receipts {
        out.push_str(&format!(
            r#"<div class="group-box" style="margin-top:10px;padding:12px 14px;"><div style="font-size:12px;color:var(--text-muted);">ReviewReceipt · {}</div><div style="font-size:13.5px;color:var(--text);margin-top:4px;">{}</div></div>"#,
            escape_html(&rcpt.verdict),
            escape_html(&rcpt.summary)
        ));
    }
    out
}

fn render_drill_action_buttons(vm: &StreamCanvasViewModel<'_>, tid_raw: &str) -> String {
    let is_arch = vm
        .drill_detail
        .map(|d| d.archived)
        .or_else(|| vm.drill_task.map(|t| t.archived))
        .unwrap_or(false);
    let (arch_act, arch_lbl) = mux::mux2(is_arch, ("unarchive", "取消归档"), ("archive", "归档任务"));
    let needs_ap = vm
        .drill_detail
        .is_some_and(|d| d.pending_approval || d.waiting_question.is_some())
        || vm.drill_task.is_some_and(|t| {
            t.waiting_question.is_some()
                || t.pending_ask.is_some()
                || t.pending_approval.is_some()
        });
    let mut drill_btns = Vec::with_capacity(5);
    drill_btns.extend(mux::mux2_owned(
        needs_ap,
        vec![
            ChipBtn::task_act("批准放行", "approve", tid_raw, true),
            ChipBtn::task_act("驳回请求", "reject", tid_raw, false),
        ],
        Vec::new(),
    ));
    drill_btns.push(ChipBtn::task_act("发起深度审计 (Auditor)", "audit", tid_raw, false));
    drill_btns.push(ChipBtn::task_act("停滞诊断", "inspect_stall", tid_raw, false));
    drill_btns.push(ChipBtn::task_act(arch_lbl, arch_act, tid_raw, false));
    render_chip_btn_strip(&drill_btns)
}

fn render_drill_detail_sections(
    detail: &TaskDetailView,
    vm: &StreamCanvasViewModel<'_>,
) -> String {
    let mut out = String::new();
    out.push_str(&mux::mux2_lazy(
        detail.directive.trim().is_empty(),
        (),
        |_| String::new(),
        |_| {
            format!(
                r#"{}{}"#,
                render_sec_label("任务指令", &detail.status_label),
                format!(
                    r#"<div class="group-box md-prose" style="padding:12px 14px;font-size:13.5px;color:var(--text);line-height:1.6;">{}</div>"#,
                    render_safe_markdown_html(&detail.directive)
                )
            )
        },
    ));
    out.push_str(&mux::mux_opt_lazy(
        detail.error_text.as_ref(),
        |err| {
            format!(
                r#"<div class="group-box" style="padding:12px 14px;border-color:color-mix(in srgb, var(--status-danger) 40%, transparent);">{}<div style="font-size:13px;color:var(--text);margin-top:6px;">{}</div></div>"#,
                render_dot_label(DotSemantic::Abnormal, "执行异常详情", true),
                escape_html(err)
            )
        },
        String::new,
    ));
    out.push_str(&mux::mux_opt_lazy(
        detail.waiting_question.as_ref(),
        |wq| {
            let tid_turn = format!("task-{}", detail.task_id);
            let card = AskUserCard {
                question: wq.clone(),
                options: vec!["确认继续".to_string()],
                resolved_choice: None,
            };
            render_ask_user_card(&tid_turn, &card)
        },
        String::new,
    ));
    let drill_raw_steps: Vec<(String, String)> = detail
        .plan_steps
        .iter()
        .filter(|(st, _)| !st.eq_ignore_ascii_case("removed"))
        .cloned()
        .collect();
    let drill_terminal = terminal_status_label_outcome(&detail.status_label)
        .or_else(|| terminal_status_label_outcome(&detail.semantic_stage));
    let drill_steps = normalize_plan_steps_for_terminal(drill_raw_steps, drill_terminal);
    out.push_str(&mux::mux2_lazy(
        drill_steps.is_empty(),
        (),
        |_| String::new(),
        |_| {
            let total = drill_steps.len();
            let done_count = drill_steps
                .iter()
                .filter(|(st, _)| plan_step_visual_meta(st).is_done)
                .count();
            let progress_pct = mux::mux2(total == 0, 0usize, done_count.saturating_mul(100) / total);
            let all_done_cls = mux::mux2(
                total > 0 && (done_count == total || drill_terminal.is_some()),
                " is-complete",
                "",
            );
            let list_html = render_plan_checklist_items_html(&drill_steps);
            let drill_title = mux::mux2(
                drill_terminal.is_some(),
                mux::mux2(drill_terminal == Some(true), "执行计划 · 已完成", "执行计划 · 已结束"),
                "执行计划",
            );
            format!(
                r#"{}<section class="v2-live-plan-card is-drill{all_done_cls}"><div class="v2-live-plan-head is-static"><span class="v2-live-plan-title-wrap"><span class="v2-live-plan-glyph" aria-hidden="true">{PLAN_HEADER_GLYPH_SVG}</span><span class="v2-live-plan-kicker">PLAN</span><span class="v2-live-plan-title">{drill_title}</span><span class="v2-live-plan-progress tabular">{done_count}/{total}</span></span></div><div class="v2-live-plan-bar" aria-hidden="true"><div class="v2-live-plan-bar-fill{all_done_cls}" style="width:{progress_pct}%"></div></div>{list_html}</section>"#,
                render_sec_label("计划步骤", ""),
            )
        },
    ));
    out.push_str(&mux::mux2_lazy(
        detail.journal_traces.is_empty(),
        (),
        |_| String::new(),
        |_| {
            format!(
                r#"{}{}"#,
                render_sec_label("工具调用", ""),
                render_tool_trace_fold(
                    &format!("drill_trace:{}", detail.task_id),
                    vm.folds,
                    &detail.journal_traces
                )
            )
        },
    ));
    out.push_str(&mux::mux2_lazy(
        detail.output_markdown.trim().is_empty(),
        (),
        |_| String::new(),
        |_| {
            format!(
                r#"{}{}"#,
                render_sec_label("执行产出", ""),
                format!(
                    r#"<div class="group-box md-prose" style="padding:14px 16px;color:var(--text);font-size:14px;line-height:1.68;">{}</div>"#,
                    render_safe_markdown_html(&detail.output_markdown)
                )
            )
        },
    ));
    out.push_str(&mux::mux2_lazy(
        detail.changed_files.is_empty(),
        (),
        |_| String::new(),
        |_| {
            let total = detail.changed_files.len();
            let fold_key = format!("changed_files:{}", detail.task_id);
            let is_open = vm.folds.is_open(&fold_key);
            let visible: Vec<&String> = mux::mux2_lazy(
                is_open || total <= 10,
                &detail.changed_files,
                |all| -> Vec<&String> { all.iter().collect() },
                |all| -> Vec<&String> { all.iter().take(10).collect() },
            );
            let rows: Vec<PlanarGroupRow> = visible
                .into_iter()
                .map(|p| PlanarGroupRow::static_kv(p.clone(), "已修改", DotSemantic::Normal))
                .collect();
            let more_html = mux::mux2_lazy(
                total > 10,
                (),
                |_| {
                    let (act_lbl, aria) = mux::mux2(is_open, ("收起变更文件", "true"), ("展开全部", "false"));
                    format!(
                        r#"<button type="button" class="v2-changed-files-toggle" data-toggle-fold="{}" aria-expanded="{aria}">{act_lbl} · {total} 个</button>"#,
                        escape_html(&fold_key),
                        aria = aria,
                    )
                },
                |_| String::new(),
            );
            format!(
                r#"{}{}{}"#,
                render_sec_label("变更文件", &format!("{total} 个")),
                render_planar_group_box(&rows),
                more_html
            )
        },
    ));
    out.push_str(&mux::mux2_lazy(
        detail.journal_events.is_empty(),
        (),
        |_| String::new(),
        |_| {
            let lines = detail
                .journal_events
                .iter()
                .rev()
                .take(25)
                .map(|(k, sum)| format!("[{k}] {sum}"))
                .collect::<Vec<_>>()
                .join("\n");
            format!(
                r#"<div class="group-box v2-debug-journal debug-only block" data-debug-info="运行事件时间线&#10;{}"></div>"#,
                escape_html(&lines)
            )
        },
    ));
    out
}

fn render_drill_detail_view(vm: &StreamCanvasViewModel<'_>) -> String {
    let tid_raw = vm.drill_task_id.unwrap_or("");
    let tid_esc = escape_html(tid_raw);
    let mut head = String::from(r#"<div data-drill-view="1">"#);
    head.push_str(&mux::mux_opt_lazy(
        vm.drill_task,
        |task| render_drill_task_header_block(task, vm),
        String::new,
    ));
    head.push_str(&mux::mux2_lazy(
        tid_raw.is_empty(),
        (),
        |_| String::new(),
        |_| render_drill_action_buttons(vm, tid_raw),
    ));
    let body = mux::mux_opt_lazy(
        vm.drill_detail,
        |detail| {
            mux::mux2_lazy(
                detail.loading,
                detail,
                |_| render_empty_group_notice("正在向守护进程拉取完整任务指令、执行产出与工具轨迹..."),
                |detail| format!("{}</div>", render_drill_detail_sections(detail, vm)),
            )
        },
        || {
            format!(
                r#"{}</div>"#,
                mux::mux2_owned(
                    vm.drill_task.is_none(),
                    format!(
                        r#"<div class="group-box" style="padding:14px;color:var(--text-muted);">未找到任务 `{tid_esc}` 的本地快照，可点击右上角刷新同步最新状态。</div>"#
                    ),
                    String::new(),
                )
            )
        },
    );
    format!("{head}{body}")
}

fn render_stop_agent_btn(vm: &StreamCanvasViewModel<'_>) -> String {
    format!(
        r#"<button type="button" class="chip-btn is-danger" data-bop="runtime:{}:stop_agent" style="margin-left:auto;flex-shrink:0;">{}<span>停止</span></button>"#,
        escape_html(vm.active_agent_key),
        render_icon_svg(IconId::ToolGuard, 12, DotSemantic::Abnormal)
    )
}

fn render_interactive_mode_role_strip(
    vm: &StreamCanvasViewModel<'_>,
    normal_label: &str,
) -> String {
    let normal_active = !vm.active_tech_master_mode;
    let normal_cls = mux::mux2(normal_active, " is-active", "");
    let tm_cls = mux::mux2(vm.active_tech_master_mode, " is-active", "");
    let normal_aria = mux::mux2(normal_active, "true", "false");
    let tm_aria = mux::mux2(vm.active_tech_master_mode, "true", "false");
    let normal_dot_html = vm
        .role_tabs
        .iter()
        .find(|tab| tab.key == vm.active_agent_key)
        .and_then(|tab| tab.dot_cls)
        .map(|dc| format!(r#"<span class="dot {dc}"></span>"#))
        .unwrap_or_default();
    let tm_ic = render_icon_svg(IconId::AgentTechMaster, 13, DotSemantic::None);
    let mut role_strip_html =
        String::from(r#"<div class="role-strip" role="tablist" aria-label="会话模式">"#);
    role_strip_html.push_str(&format!(
        r#"<button type="button" class="role-tab{normal_cls}" data-set-agent-mode="normal" role="tab" aria-selected="{normal_aria}">{normal_dot_html}<span>{}</span></button>"#,
        escape_html(normal_label),
    ));
    role_strip_html.push_str(&format!(
        r#"<button type="button" class="role-tab{tm_cls}" data-set-agent-mode="tech_master" role="tab" aria-selected="{tm_aria}">{tm_ic}<span>技术大师</span></button>"#,
    ));
    for tab in vm.role_tabs.iter().filter(|tab| tab.key != vm.active_agent_key) {
        let active_cls = mux::mux2(tab.is_active, " is-active", "");
        let dot_html = mux::mux_opt_lazy(
            tab.dot_cls,
            |dc| format!(r#"<span class="dot {dc}"></span>"#),
            String::new,
        );
        role_strip_html.push_str(&format!(
            r#"<button type="button" class="role-tab{active_cls}" data-select-session="{}">{dot_html}<span>{}</span></button>"#,
            escape_html(&tab.key),
            escape_html(&tab.label),
        ));
    }
    role_strip_html.push_str(&mux::mux2_lazy(
        vm.session_has_live_task,
        (),
        |_| render_stop_agent_btn(vm),
        |_| String::new(),
    ));
    role_strip_html.push_str("</div>");
    role_strip_html
}

fn render_stream_head_ceo(vm: &StreamCanvasViewModel<'_>) -> String {
    let role_strip_html = render_interactive_mode_role_strip(vm, "CEO");
    format!(
        r#"<header class="scene-head"><div class="scene-title-row"><div class="scene-title">{}</div></div><div class="scene-sub">{}</div>{role_strip_html}</header>"#,
        escape_html(&vm.header_title),
        escape_html(&vm.header_subtitle),
    )
}

fn render_stream_head_project(vm: &StreamCanvasViewModel<'_>) -> String {
    let role_strip_html = mux::mux2_lazy(
        vm.active_agent_key.ends_with(":explicit")
            || vm.active_agent_key.ends_with(":tech_master"),
        (),
        |_| render_interactive_mode_role_strip(vm, "交互 Agent"),
        |_| {
            mux::mux2_lazy(
                vm.role_tabs.is_empty() && !vm.session_has_live_task,
                (),
                |_| String::new(),
                |_| {
                    let mut role_strip_html =
                        String::from(r#"<div class="role-strip" role="tablist" aria-label="会话角色">"#);
                    for tab in &vm.role_tabs {
                        let active_cls = mux::mux2(tab.is_active, " is-active", "");
                        let dot_html = mux::mux_opt_lazy(
                            tab.dot_cls,
                            |dc| format!(r#"<span class="dot {dc}"></span>"#),
                            String::new,
                        );
                        role_strip_html.push_str(&format!(
                            r#"<button type="button" class="role-tab{active_cls}" data-select-session="{}">{dot_html}<span>{}</span></button>"#,
                            escape_html(&tab.key),
                            escape_html(&tab.label),
                        ));
                    }
                    role_strip_html.push_str(&mux::mux2_lazy(vm.session_has_live_task, (), |_| render_stop_agent_btn(vm), |_| String::new()));
                    role_strip_html.push_str("</div>");
                    role_strip_html
                },
            )
        },
    );
    format!(
        r#"<header class="scene-head"><div class="scene-title-row"><div class="scene-title">{}</div></div><div class="scene-sub">{}</div>{role_strip_html}</header>"#,
        escape_html(&vm.header_title),
        escape_html(&vm.header_subtitle),
    )
}

fn render_stream_head_drill(vm: &StreamCanvasViewModel<'_>) -> String {
    let owner_lbl = format!("进入所属会话（{}） ↗", vm.drill_owner_label);
    let proj_lbl = format!("进入项目（{}） ↗", vm.drill_project_name);
    let mut nav = vec![ChipBtn::attr("← 返回上一会话", "data-ui-act", "exit-drill", true)];
    nav.extend(mux::mux_opt_lazy(
        vm.drill_owner_agent_key.as_ref(),
        |ak| vec![ChipBtn::attr(&owner_lbl, "data-select-session", ak, false)],
        Vec::new,
    ));
    nav.extend(mux::mux_opt_lazy(
        vm.drill_project_id.as_ref(),
        |pid| vec![ChipBtn::attr(&proj_lbl, "data-select-project", pid, false)],
        Vec::new,
    ));
    format!(
        r#"<header class="scene-head"><div class="scene-title-row"><div class="scene-title">{}</div></div><div class="scene-sub">{}</div>{}</header>"#,
        escape_html(&vm.header_title),
        escape_html(&vm.header_subtitle),
        render_chip_btn_strip(&nav),
    )
}

fn render_scene_head(vm: &StreamCanvasViewModel<'_>) -> String {
    mux::priority_mux_lazy(
        vm,
        [
            (vm.scene == PrimaryScene::CeoOriginHome, |vm| render_stream_head_ceo(vm)),
            (
                vm.scene == PrimaryScene::ProjectExplicitSession,
                |vm| render_stream_head_project(vm),
            ),
        ],
        |vm| render_stream_head_drill(vm),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V2MessageInteractionState {
    Idle,
    Selected,
    Editing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct V2MessageInteractionRule {
    pub is_editing: Option<bool>,
    pub is_selected: Option<bool>,
    pub has_seq: Option<bool>,
    pub more_open: Option<bool>,
    pub state: V2MessageInteractionState,
    pub show_action_bar: bool,
    pub show_edit_card: bool,
    pub show_edit_btn: bool,
    pub show_fork_btn: bool,
    pub show_more_menu: bool,
    pub block_cls: &'static str,
}

// @table:decisions object=UiV2MessageInteraction kind=message_interaction module=borderless_stream_chip
pub const V2_MESSAGE_INTERACTION_TABLE: &[V2MessageInteractionRule] = &[
    V2MessageInteractionRule { is_editing: Some(true), is_selected: None, has_seq: Some(true), more_open: None, state: V2MessageInteractionState::Editing, show_action_bar: false, show_edit_card: true, show_edit_btn: false, show_fork_btn: false, show_more_menu: false, block_cls: " is-msg-editing" },
    V2MessageInteractionRule { is_editing: Some(true), is_selected: None, has_seq: Some(false), more_open: None, state: V2MessageInteractionState::Editing, show_action_bar: false, show_edit_card: true, show_edit_btn: false, show_fork_btn: false, show_more_menu: false, block_cls: " is-msg-editing" },
    V2MessageInteractionRule { is_editing: Some(false), is_selected: None, has_seq: Some(true), more_open: Some(true), state: V2MessageInteractionState::Selected, show_action_bar: true, show_edit_card: false, show_edit_btn: true, show_fork_btn: true, show_more_menu: true, block_cls: " is-msg-selected" },
    V2MessageInteractionRule { is_editing: Some(false), is_selected: Some(true), has_seq: Some(true), more_open: Some(false), state: V2MessageInteractionState::Selected, show_action_bar: true, show_edit_card: false, show_edit_btn: true, show_fork_btn: true, show_more_menu: false, block_cls: " is-msg-selected" },
    V2MessageInteractionRule { is_editing: Some(false), is_selected: Some(false), has_seq: Some(true), more_open: Some(false), state: V2MessageInteractionState::Idle, show_action_bar: false, show_edit_card: false, show_edit_btn: true, show_fork_btn: true, show_more_menu: false, block_cls: "" },
    V2MessageInteractionRule { is_editing: Some(false), is_selected: None, has_seq: Some(false), more_open: Some(true), state: V2MessageInteractionState::Selected, show_action_bar: true, show_edit_card: false, show_edit_btn: false, show_fork_btn: false, show_more_menu: true, block_cls: " is-msg-selected" },
    V2MessageInteractionRule { is_editing: Some(false), is_selected: Some(true), has_seq: Some(false), more_open: Some(false), state: V2MessageInteractionState::Selected, show_action_bar: true, show_edit_card: false, show_edit_btn: false, show_fork_btn: false, show_more_menu: false, block_cls: " is-msg-selected" },
    V2MessageInteractionRule { is_editing: Some(false), is_selected: Some(false), has_seq: Some(false), more_open: Some(false), state: V2MessageInteractionState::Idle, show_action_bar: false, show_edit_card: false, show_edit_btn: false, show_fork_btn: false, show_more_menu: false, block_cls: "" },
];

pub fn resolve_v2_message_interaction(
    is_editing: bool,
    is_selected: bool,
    has_seq: bool,
    more_open: bool,
) -> &'static V2MessageInteractionRule {
    appsdk_table_engine::find_rule(V2_MESSAGE_INTERACTION_TABLE, |r| {
        r.is_editing.is_none_or(|v| v == is_editing)
            && r.is_selected.is_none_or(|v| v == is_selected)
            && r.has_seq.is_none_or(|v| v == has_seq)
            && r.more_open.is_none_or(|v| v == more_open)
    })
    .ok()
    .flatten()
    .unwrap_or(&V2_MESSAGE_INTERACTION_TABLE[7])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V2MessageTransitionEvent {
    SelectToggle,
    EnterEdit,
    CancelEdit,
    SubmitEdit,
    ToggleMore,
    Clear,
}

// @table:transitions id=ui.v2-message.fsm initial=Idle
pub const V2_MESSAGE_TRANSITION_TABLE: &[TransitionRow<
    V2MessageInteractionState,
    (V2MessageTransitionEvent, bool),
    (bool, bool),
>] = &[
    TransitionRow { from: V2MessageInteractionState::Idle, on: (V2MessageTransitionEvent::SelectToggle, false), to: V2MessageInteractionState::Selected, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Idle, on: (V2MessageTransitionEvent::SelectToggle, true), to: V2MessageInteractionState::Selected, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Selected, on: (V2MessageTransitionEvent::SelectToggle, true), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Selected, on: (V2MessageTransitionEvent::SelectToggle, false), to: V2MessageInteractionState::Selected, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Editing, on: (V2MessageTransitionEvent::SelectToggle, true), to: V2MessageInteractionState::Editing, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Editing, on: (V2MessageTransitionEvent::SelectToggle, false), to: V2MessageInteractionState::Selected, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Idle, on: (V2MessageTransitionEvent::EnterEdit, false), to: V2MessageInteractionState::Editing, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Idle, on: (V2MessageTransitionEvent::EnterEdit, true), to: V2MessageInteractionState::Editing, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Selected, on: (V2MessageTransitionEvent::EnterEdit, false), to: V2MessageInteractionState::Editing, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Selected, on: (V2MessageTransitionEvent::EnterEdit, true), to: V2MessageInteractionState::Editing, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Editing, on: (V2MessageTransitionEvent::EnterEdit, false), to: V2MessageInteractionState::Editing, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Editing, on: (V2MessageTransitionEvent::EnterEdit, true), to: V2MessageInteractionState::Editing, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Idle, on: (V2MessageTransitionEvent::CancelEdit, false), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Idle, on: (V2MessageTransitionEvent::CancelEdit, true), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Selected, on: (V2MessageTransitionEvent::CancelEdit, false), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Selected, on: (V2MessageTransitionEvent::CancelEdit, true), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Editing, on: (V2MessageTransitionEvent::CancelEdit, false), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Editing, on: (V2MessageTransitionEvent::CancelEdit, true), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Idle, on: (V2MessageTransitionEvent::SubmitEdit, false), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Idle, on: (V2MessageTransitionEvent::SubmitEdit, true), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Selected, on: (V2MessageTransitionEvent::SubmitEdit, false), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Selected, on: (V2MessageTransitionEvent::SubmitEdit, true), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Editing, on: (V2MessageTransitionEvent::SubmitEdit, false), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Editing, on: (V2MessageTransitionEvent::SubmitEdit, true), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Selected, on: (V2MessageTransitionEvent::ToggleMore, true), to: V2MessageInteractionState::Selected, action: (false, true) },
    TransitionRow { from: V2MessageInteractionState::Selected, on: (V2MessageTransitionEvent::ToggleMore, false), to: V2MessageInteractionState::Selected, action: (true, false) },
    TransitionRow { from: V2MessageInteractionState::Idle, on: (V2MessageTransitionEvent::ToggleMore, false), to: V2MessageInteractionState::Selected, action: (true, false) },
    TransitionRow { from: V2MessageInteractionState::Idle, on: (V2MessageTransitionEvent::ToggleMore, true), to: V2MessageInteractionState::Selected, action: (true, false) },
    TransitionRow { from: V2MessageInteractionState::Editing, on: (V2MessageTransitionEvent::ToggleMore, false), to: V2MessageInteractionState::Selected, action: (true, false) },
    TransitionRow { from: V2MessageInteractionState::Editing, on: (V2MessageTransitionEvent::ToggleMore, true), to: V2MessageInteractionState::Selected, action: (true, false) },
    TransitionRow { from: V2MessageInteractionState::Idle, on: (V2MessageTransitionEvent::Clear, false), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Idle, on: (V2MessageTransitionEvent::Clear, true), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Selected, on: (V2MessageTransitionEvent::Clear, false), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Selected, on: (V2MessageTransitionEvent::Clear, true), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Editing, on: (V2MessageTransitionEvent::Clear, false), to: V2MessageInteractionState::Idle, action: (false, false) },
    TransitionRow { from: V2MessageInteractionState::Editing, on: (V2MessageTransitionEvent::Clear, true), to: V2MessageInteractionState::Idle, action: (false, false) },
];

pub fn resolve_v2_message_transition(
    current_state: V2MessageInteractionState,
    event: V2MessageTransitionEvent,
    same_turn: bool,
) -> (V2MessageInteractionState, bool, bool) {
    appsdk_table_engine::find_rule(V2_MESSAGE_TRANSITION_TABLE, |r| {
        r.from == current_state && r.on == (event, same_turn)
    })
    .ok()
    .flatten()
    .map_or(
        (V2MessageInteractionState::Idle, false, false),
        |r| (r.to, r.action.0, r.action.1),
    )
}

/// Parses V1-compatible `[来自 sender · subject] body` inter-agent envelopes so the V2
/// timeline renders other Agent messages with an explicit source header instead of a raw
/// user prompt.
fn split_incoming_agent_message(raw: &str) -> Option<(&str, &str)> {
    let src = raw.trim_start();
    let rest = src.strip_prefix("[来自 ")?;
    let close = rest.find(']')?;
    let header = rest[..close].trim();
    (!header.is_empty()).then(|| (header, rest[close + 1..].trim_start()))
}

#[derive(Debug, Clone, Copy)]
pub struct ConclusionOutcomeVisualRule {
    pub outcome: &'static str,
    pub cls_suffix: &'static str,
    pub stamp: &'static str,
    pub footer: &'static str,
}

// @table:decisions object=UiV2ConclusionOutcome kind=conclusion_outcome_visual module=borderless_stream_chip
pub const CONCLUSION_OUTCOME_VISUAL_TABLE: &[ConclusionOutcomeVisualRule] = &[
    ConclusionOutcomeVisualRule {
        outcome: "succeeded",
        cls_suffix: " is-succeeded",
        stamp: "✓ 任务已完成 · 正式结案",
        footer: "— ✓ 本轮任务已正式结案 —",
    },
    ConclusionOutcomeVisualRule {
        outcome: "failed",
        cls_suffix: " is-failed",
        stamp: "✕ 任务执行失败 · 已结束",
        footer: "— ✕ 本轮任务因异常结束 —",
    },
    ConclusionOutcomeVisualRule {
        outcome: "blocked",
        cls_suffix: " is-blocked",
        stamp: "⚠ 任务受阻 · 等待处理",
        footer: "— ⚠ 本轮任务当前受阻 —",
    },
    ConclusionOutcomeVisualRule {
        outcome: "stopped",
        cls_suffix: " is-stopped",
        stamp: "■ 任务已停止 · 已结束",
        footer: "— ■ 本轮任务已停止 —",
    },
];

pub fn resolve_conclusion_outcome_visual(outcome: &str) -> &'static ConclusionOutcomeVisualRule {
    let normalized = outcome.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(CONCLUSION_OUTCOME_VISUAL_TABLE, |r| {
        r.outcome == normalized.as_str()
    })
    .ok()
    .flatten()
    .unwrap_or(&CONCLUSION_OUTCOME_VISUAL_TABLE[0])
}

fn render_turn_block(
    vm: &StreamCanvasViewModel<'_>,
    turn: &ConversationTurnEntry,
) -> String {
    let tid = escape_html(&turn.turn_id);
    let ak_esc = escape_html(vm.active_agent_key);
    let is_editing = vm.editing_turn_id == Some(turn.turn_id.as_str());
    let is_selected = vm.selected_turn_id == Some(turn.turn_id.as_str());
    let more_open = vm.more_menu_turn_id == Some(turn.turn_id.as_str());
    let user_prompt_text = turn.user_prompt.trim();
    let has_user_prompt = !user_prompt_text.is_empty();
    let incoming = split_incoming_agent_message(user_prompt_text);
    let ui_rule = resolve_v2_message_interaction(is_editing, is_selected, turn.seq.is_some(), more_open);
    let vis_cls = mux::mux2(ui_rule.show_action_bar, " is-visible", "");
    let time_html = mux::mux2_lazy(
        turn.timestamp_label.trim().is_empty(),
        (),
        |_| String::new(),
        |_| format!(r#"<span class="v2-msg-action-time">{}</span>"#, escape_html(&turn.timestamp_label)),
    );
    let fork_icon_btn = mux::mux_opt_lazy(
        turn.seq,
        |seq| {
            format!(
                r#"<button type="button" class="v2-msg-icon-btn msg-icon-btn" data-bop="agent:{ak_esc}:session_fork" data-bop-arg1="{seq}" data-tooltip="分叉" aria-label="分叉">{}</button>"#,
                render_icon_svg(IconId::ActFork, 15, DotSemantic::None),
            )
        },
        String::new,
    );
    let edit_icon_btn = mux::mux2_lazy(
        ui_rule.show_edit_btn && incoming.is_none(),
        (),
        |_| {
            format!(
                r#"<button type="button" class="v2-msg-icon-btn msg-icon-btn" data-edit-turn="{tid}" data-tooltip="修改" aria-label="修改">{}</button>"#,
                render_icon_svg(IconId::ActEdit, 15, DotSemantic::None),
            )
        },
        |_| String::new(),
    );
    let remove_menu_item = mux::mux_opt_lazy(
        turn.seq,
        |seq| {
            format!(
                r#"<button type="button" class="v2-msg-more-item is-danger" role="menuitem" data-bop="agent:{ak_esc}:session_remove" data-bop-arg1="{seq}"><span>移除</span></button>"#
            )
        },
        String::new,
    );
    let more_menu_html = mux::mux2_lazy(
        ui_rule.show_more_menu,
        (),
        |_| {
            format!(
                r#"<div class="v2-msg-more-menu" role="menu"><button type="button" class="v2-msg-more-item" role="menuitem" data-rerun-turn="{tid}">{}<span>回填重跑</span></button>{remove_menu_item}</div>"#,
                render_icon_svg(IconId::ActRerun, 13, DotSemantic::None),
            )
        },
        |_| String::new(),
    );
    let more_active_cls = mux::mux2(ui_rule.show_more_menu, " is-active", "");
    let user_zone = mux::mux2_lazy(
        !has_user_prompt,
        (),
        |_| String::new(),
        |_| {
            let bubble_cls = mux::mux2(
                incoming.is_some(),
                "user-bubble msg-user-bubble is-from-agent",
                "user-bubble msg-user-bubble",
            );
            mux::mux2_lazy(
                ui_rule.show_edit_card && incoming.is_none(),
                (),
                |_| {
                    let draft_esc = escape_html(vm.editing_turn_draft);
                    let disabled_attr = mux::mux2(vm.editing_turn_draft.trim().is_empty(), " disabled", "");
                    format!(
                        r#"<div class="user-bubble-row is-editing"><div class="v2-msg-edit-card"><textarea class="v2-msg-edit-input" data-edit-input-turn="{tid}" rows="2" aria-label="修改消息">{draft_esc}</textarea><div class="v2-msg-edit-actions"><button type="button" class="v2-msg-edit-cancel" data-cancel-edit-turn="{tid}">取消</button><button type="button" class="v2-msg-edit-send" data-submit-edit-turn="{tid}"{disabled_attr}>发送</button></div></div></div>"#
                    )
                },
                |_| {
                    let copy_user_svg = render_icon_svg(IconId::ActCopy, 15, DotSemantic::None);
                    let more_svg = render_icon_svg(IconId::ActMore, 15, DotSemantic::None);
                    let user_imgs_html = mux::mux_opt_lazy(
                        vm.turn_user_images.get(&turn.turn_id),
                        |imgs| {
                            let mut buf = String::from(r#"<div class="user-turn-images-row">"#);
                            for p in imgs {
                                buf.push_str(&render_inline_image_card_html(
                                    vm.daemon_base_url,
                                    p,
                                    Some("用户附图"),
                                ));
                            }
                            buf.push_str("</div>");
                            buf
                        },
                        String::new,
                    );
                    let body_html = mux::mux_opt_lazy(
                        incoming,
                        |(header, body)| {
                            format!(
                                r#"<div class="v2-incoming-agent-source" style="font-size:11px;color:var(--text-muted);margin-bottom:4px;">来自 {}</div><div class="md-prose">{}</div>"#,
                                escape_html(header),
                                render_markdown_with_base(body, vm.daemon_base_url),
                            )
                        },
                        || format!(r#"<div class="md-prose">{}</div>"#, escape_html(user_prompt_text)),
                    );
                    format!(
                        r#"<div class="user-bubble-row">{user_imgs_html}<div class="{bubble_cls}" data-select-turn="{tid}">{body_html}</div><div class="v2-msg-action-bar msg-action-bar is-user{vis_cls}">{time_html}<button type="button" class="v2-msg-icon-btn msg-icon-btn" data-copy-user-turn="{tid}" data-tooltip="复制" aria-label="复制">{copy_user_svg}</button>{fork_icon_btn}{edit_icon_btn}<div class="v2-msg-more-wrap"><button type="button" class="v2-msg-icon-btn msg-icon-btn{more_active_cls}" data-more-turn="{tid}" data-tooltip="更多" aria-label="更多">{more_svg}</button>{more_menu_html}</div></div></div>"#
                    )
                },
            )
        },
    );
    let has_assistant = !turn.assistant_markdown.trim().is_empty();
    let only_optimistic_send_trace = !turn.tool_traces.is_empty()
        && turn.tool_traces.iter().all(|tr| tr.tool_name == "session.send");
    let has_traces = !turn.tool_traces.is_empty() && !only_optimistic_send_trace;
    let has_deliverables = !turn.deliverables.is_empty();
    let live_inline_owns_ask = turn.turn_id.strip_prefix("task-").is_some_and(|tid| {
        let live_tasks: &[&TaskSnapshot] = mux::mux2_lazy(
            vm.scene == PrimaryScene::CeoOriginHome,
            (),
            |_| vm.ceo_global_active_tasks.as_slice(),
            |_| {
                mux::mux2_lazy(
                    vm.scene == PrimaryScene::ProjectExplicitSession,
                    (),
                    |_| vm.project_active_tasks.as_slice(),
                    |_| &[][..],
                )
            },
        );
        live_tasks
            .iter()
            .copied()
            .filter(|t| !t.archived && t.status.is_live())
            .take(3)
            .any(|t| {
                t.task_id == tid
                    && (t.pending_ask.is_some() || t.status == ha_types::TaskStatus::Waiting)
            })
    });
    let has_pending = turn.pending_ask.is_some() && !live_inline_owns_ask;
    let conclusion_meta = turn
        .conclusion_outcome
        .as_deref()
        .map(resolve_conclusion_outcome_visual);
    let has_conclusion = conclusion_meta.is_some();
    let mut rendered = String::new();
    let pending_on_user = has_pending && has_user_prompt && !has_assistant && !has_deliverables && !has_traces;
    mux::mux2_lazy(
        has_user_prompt,
        &mut rendered,
        |buf| {
            let user_cls = mux::mux2(
                incoming.is_some(),
                "stream-turn-block msg user is-user-clean is-plain-user msg-side-right from-agent-msg",
                "stream-turn-block msg user is-user-clean is-plain-user msg-side-right",
            );
            buf.push_str(&format!(
                r#"<article class="{user_cls}{}" data-turn-id="{tid}">{user_zone}"#,
                ui_rule.block_cls,
            ));
            mux::mux2_lazy(
                pending_on_user,
                &mut *buf,
                |b| {
                    b.push_str(&mux::mux_opt_lazy(
                        turn.pending_ask.as_ref(),
                        |ask| render_ask_user_card(&turn.turn_id, ask),
                        String::new,
                    ));
                },
                |_| {},
            );
            buf.push_str("</article>");
        },
        |_| {},
    );
    mux::mux2_lazy(
        has_assistant || has_traces || has_deliverables || has_conclusion || (has_pending && !pending_on_user),
        &mut rendered,
        |buf| {
            let article_cls = mux::mux2_lazy(
                conclusion_meta.is_some(),
                (),
                |_| {
                    format!(
                        "stream-turn-block msg assistant msg-task-conclusion{} msg-side-left{}",
                        conclusion_meta.map(|m| m.cls_suffix).unwrap_or(""),
                        ui_rule.block_cls
                    )
                },
                |_| {
                    format!(
                        "stream-turn-block msg assistant is-plain-assistant msg-side-left{}",
                        ui_rule.block_cls
                    )
                },
            );
            buf.push_str(&format!(
                r#"<article class="{article_cls}" data-turn-id="{tid}">"#
            ));
            let fold_key = format!("trace:{}", turn.turn_id);
            buf.push_str(&render_tool_trace_fold(&fold_key, vm.folds, &turn.tool_traces));
            buf.push_str(&mux::mux2_lazy(
                !has_assistant && !has_conclusion,
                (),
                |_| String::new(),
                |_| {
                    let agent_lbl = escape_html(&vm.header_title);
                    let ts_lbl = escape_html(&turn.timestamp_label);
                    let copy_icon = render_icon_svg(IconId::ActCopy, 15, DotSemantic::None);
                    let conclusion_title = turn.conclusion_title.trim();
                    let conclusion_summary = turn.conclusion_summary.trim();
                    let fallback_source = mux::mux2_lazy(
                        !conclusion_summary.is_empty(),
                        conclusion_summary,
                        |summary| summary.to_string(),
                        |_| {
                            mux::mux2_lazy(
                                !conclusion_title.is_empty(),
                                conclusion_title,
                                |title| format!("任务「{title}」已结束。"),
                                |_| "任务已结束。".to_string(),
                            )
                        },
                    );
                    let body_src = mux::mux2_lazy(
                        has_assistant,
                        &turn.assistant_markdown,
                        |md| md.clone(),
                        |_| fallback_source.clone(),
                    );
                    let md = render_markdown_with_base(&body_src, vm.daemon_base_url);
                    let title_html = mux::mux2_lazy(
                        has_conclusion && !conclusion_title.is_empty(),
                        conclusion_title,
                        |title| {
                            format!(
                                r#"<div class="task-conclusion-task">{}</div>"#,
                                escape_html(title)
                            )
                        },
                        |_| String::new(),
                    );
                    let summary_html = mux::mux2_lazy(
                        has_conclusion
                            && !conclusion_summary.is_empty()
                            && !turn.assistant_markdown.contains(conclusion_summary),
                        conclusion_summary,
                        |summary| {
                            format!(
                                r#"<div class="task-conclusion-summary md-prose">{}</div>"#,
                                render_markdown_with_base(summary, vm.daemon_base_url)
                            )
                        },
                        |_| String::new(),
                    );
                    mux::mux2_lazy(
                        has_conclusion,
                        (),
                        |_| {
                            let meta = conclusion_meta
                                .unwrap_or(&CONCLUSION_OUTCOME_VISUAL_TABLE[0]);
                            format!(
                                r#"<div class="msg-channel-bar is-left"><span class="msg-channel-pill is-self">{agent_lbl}</span><span class="msg-channel-sub">任务结论</span><span class="msg-channel-time">响应 {ts_lbl}</span></div><div class="task-conclusion-banner"><div class="task-conclusion-banner-left"><span class="task-conclusion-stamp">{stamp}</span></div></div>{title_html}<div class="md-body" data-select-turn="{tid}">{md}</div>{summary_html}<div class="task-conclusion-footer">{footer}</div><div class="v2-msg-action-bar msg-action-bar is-assistant{vis_cls}">{time_html}<button type="button" class="v2-msg-icon-btn msg-icon-btn" data-copy-turn="{tid}" data-tooltip="复制" aria-label="复制">{copy_icon}</button>{fork_icon_btn}</div>"#,
                                stamp = meta.stamp,
                                footer = meta.footer,
                            )
                        },
                        |_| {
                            format!(
                                r#"<div class="md-body" data-select-turn="{tid}">{md}</div><div class="v2-msg-action-bar msg-action-bar is-assistant{vis_cls}">{time_html}<button type="button" class="v2-msg-icon-btn msg-icon-btn" data-copy-turn="{tid}" data-tooltip="复制" aria-label="复制">{copy_icon}</button>{fork_icon_btn}</div>"#
                            )
                        },
                    )
                },
            ));
            buf.push_str(&mux::mux2_lazy(
                turn.deliverables.is_empty(),
                (),
                |_| String::new(),
                |_| {
                    format!(
                        r#"<div class="turn-deliverable-zone" style="margin-top:10px;">{}</div>"#,
                        render_present_deck_html(vm.daemon_base_url, &turn.deliverables)
                    )
                },
            ));
            mux::mux2_lazy(
                has_pending && !pending_on_user,
                &mut *buf,
                |b| {
                    b.push_str(&mux::mux_opt_lazy(
                        turn.pending_ask.as_ref(),
                        |ask| render_ask_user_card(&turn.turn_id, ask),
                        String::new,
                    ));
                },
                |_| {},
            );
            buf.push_str("</article>");
        },
        |_| {},
    );
    rendered
}

fn render_scene_approvals(vm: &StreamCanvasViewModel<'_>) -> String {
    mux::mux2_lazy(
        vm.scene_approvals.is_empty(),
        (),
        |_| String::new(),
        |_| {
            let heading = mux::mux2(
                vm.scene == PrimaryScene::ProjectExplicitSession,
                "当前项目待人工审批",
                "待人工裁决",
            );
            let right_lbl = render_dot_label(
                DotSemantic::Abnormal,
                &format!("{} 项待裁决", vm.scene_approvals.len()),
                true,
            );
            let mut out = format!(
                r#"<section id="ha-inline-scene-approvals" aria-label="{heading}" style="margin:12px 0 14px;display:flex;flex-direction:column;gap:10px;">{}"#,
                render_sec_label_raw(heading, &right_lbl)
            );
            for ap in &vm.scene_approvals {
                let is_multi = vm
                    .approval_extra_meta
                    .get(&ap.id)
                    .is_some_and(|m| m.multi_select)
                    || vm
                        .sse_store
                        .get_task(&ap.id)
                        .and_then(|t| t.pending_ask.as_ref())
                        .is_some_and(|pa| pa.multi_select);
                let selected = vm
                    .approval_multi_selected
                    .get(&ap.id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let audit = vm.approval_audit_advice.get(&ap.id).map(|adv| {
                    crate::ops::ApprovalAuditView {
                        status: adv.status.as_str(),
                        verdict: adv.verdict.as_str(),
                        advice: adv.advice.as_str(),
                    }
                });
                out.push_str(&crate::ops::render_approval_detail_card_html(
                    &crate::ops::ApprovalCardView {
                        task_id: &ap.id,
                        ticket_id: &ap.ticket_id,
                        project_label: Some(ap.project_name.as_str()),
                        kind_tag: &ap.kind_tag,
                        reviewer_hint: &ap.reviewer_hint,
                        title: &ap.title,
                        reason: &ap.reason,
                        daemon_base_url: vm.daemon_base_url,
                        options: &ap.options,
                        is_multi,
                        selected,
                        audit,
                    },
                ));
            }
            out.push_str("</section>");
            out
        },
    )
}

fn worker_overview_note(task: &TaskSnapshot) -> String {
    let raw = task
        .progress_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(task.title.trim());
    let line = raw.lines().next().unwrap_or("").trim();
    let clipped: String = line.chars().take(88).collect();
    mux::mux2_owned(
        line.chars().count() > 88,
        format!("{clipped}…"),
        clipped,
    )
}

fn session_task_is_working(
    vm: &StreamCanvasViewModel<'_>,
    task: &TaskSnapshot,
) -> bool {
    vm.working_task_ids.contains(&task.task_id)
}

/// Overview panes only surface tasks that are currently online:
/// stopped/succeeded/failed/archived tasks and tasks whose runtime is offline are excluded.
fn session_task_is_overview_live(
    vm: &StreamCanvasViewModel<'_>,
    task: &TaskSnapshot,
) -> bool {
    let rt = vm.task_runtime_status.get(&task.task_id).copied();
    is_task_runtime_online(task, rt)
}

fn session_task_is_waiting(
    vm: &StreamCanvasViewModel<'_>,
    task: &TaskSnapshot,
) -> bool {
    session_task_is_overview_live(vm, task) && !session_task_is_working(vm, task)
}

fn session_task_dot(vm: &StreamCanvasViewModel<'_>, task: &TaskSnapshot) -> &'static str {
    let rt = vm.task_runtime_status.get(&task.task_id).copied();
    task_effective_dot_css_class(task, rt)
}

fn session_task_status(vm: &StreamCanvasViewModel<'_>, task: &TaskSnapshot) -> &'static str {
    let rt = vm.task_runtime_status.get(&task.task_id).copied();
    task_effective_status_short_label(task, rt)
}

fn session_subview_counts(vm: &StreamCanvasViewModel<'_>) -> (usize, usize) {
    let working_count = vm
        .session_worker_tasks
        .iter()
        .filter(|t| session_task_is_overview_live(vm, t))
        .count();
    let orchestrator_count = vm
        .session_worker_tasks
        .iter()
        .filter(|t| t.parent_task_id.is_none() && session_task_is_overview_live(vm, t))
        .count();
    (orchestrator_count, working_count)
}

fn render_session_subview_tabs(vm: &StreamCanvasViewModel<'_>) -> String {
    let (orchestrator_count, working_count) = session_subview_counts(vm);
    let live_working = vm
        .session_worker_tasks
        .iter()
        .filter(|t| session_task_is_working(vm, t))
        .count();
    let live_waiting = vm
        .session_worker_tasks
        .iter()
        .filter(|t| session_task_is_waiting(vm, t))
        .count();
    let interactive_dot = mux::priority_mux(
        [
            (
                live_working > 0 || vm.session_has_live_task,
                r#"<span class="dot live" aria-hidden="true"></span>"#,
            ),
            (
                live_waiting > 0,
                r#"<span class="dot wait" aria-hidden="true"></span>"#,
            ),
        ],
        r#"<span class="dot idle" aria-hidden="true"></span>"#,
    );
    let interactive_tab_label = mux::mux2(
        ha_types::ConsoleAgentRole::from_agent_key(vm.active_agent_key)
            == ha_types::ConsoleAgentRole::TechMaster,
        "TechMaster · 升级官",
        mux::mux2(vm.active_tech_master_mode, "技术大师", "交互 Agent"),
    );
    let rows = [
        ("interactive", interactive_tab_label, None::<usize>),
        ("orchestrator", "编排", Some(orchestrator_count)),
        ("workers", "Workers", Some(working_count)),
        ("board", "Board", Some(vm.board_notes_count)),
    ];
    let mut out = String::from(r#"<div class="session-view-tabs" role="tablist" aria-label="Session 视图">"#);
    for (key, label, count) in rows {
        let is_act = vm.session_subview == key;
        let cls = mux::mux2(is_act, "session-view-tab is-active", "session-view-tab");
        let aria = mux::mux2(is_act, "true", "false");
        let dot = mux::mux2(key == "interactive", interactive_dot, "");
        let num = mux::mux_opt_lazy(
            count,
            |n| format!(r#"<span class="session-view-count">{n}</span>"#),
            String::new,
        );
        out.push_str(&format!(
            r#"<button type="button" class="{cls}" data-session-subview="{key}" role="tab" aria-selected="{aria}">{dot}<span>{label}</span>{num}</button>"#
        ));
    }
    let can_toggle_mode = vm.active_agent_key == "global:ceo"
        || vm.active_agent_key.ends_with(":explicit")
        || vm.active_agent_key.ends_with(":tech_master");
    out.push_str(&mux::mux2_lazy(
        can_toggle_mode,
        (),
        |_| {
            let normal_active = !vm.active_tech_master_mode;
            let normal_cls = mux::mux2(normal_active, " is-active", "");
            let tm_cls = mux::mux2(vm.active_tech_master_mode, " is-active", "");
            let normal_aria = mux::mux2(normal_active, "true", "false");
            let tm_aria = mux::mux2(vm.active_tech_master_mode, "true", "false");
            let tm_ic = render_icon_svg(IconId::AgentTechMaster, 13, DotSemantic::None);
            format!(
                r#"<div class="v2-mode-switch" role="tablist" aria-label="对话角色模式" style="margin-left:auto;"><button type="button" class="v2-mode-pill{normal_cls}" data-set-agent-mode="normal" role="tab" aria-selected="{normal_aria}">交互</button><button type="button" class="v2-mode-pill{tm_cls}" data-set-agent-mode="tech_master" role="tab" aria-selected="{tm_aria}">{tm_ic}<span>技术大师</span></button></div>"#
            )
        },
        |_| String::new(),
    ));
    out.push_str("</div>");
    out
}

fn worker_full_note(task: &TaskSnapshot) -> String {
    let raw = task
        .progress_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(task.title.trim());
    raw.to_string()
}

fn render_session_stat_summary(working: usize, waiting: usize, done: usize) -> String {
    format!(
        r#"<div class="session-stat-summary" role="status"><span class="session-stat-pill"><span class="dot live" aria-hidden="true"></span>运行中 <strong>{working}</strong></span><span class="session-stat-sep">·</span><span class="session-stat-pill"><span class="dot wait" aria-hidden="true"></span>等待 <strong>{waiting}</strong></span><span class="session-stat-sep">·</span><span class="session-stat-pill"><span class="dot done" aria-hidden="true"></span>已完成 <strong>{done}</strong></span></div>"#
    )
}

struct SessionHierarchyNode<'a> {
    task: &'a TaskSnapshot,
    is_external_anchor: bool,
    children: Vec<SessionHierarchyNode<'a>>,
}

fn origin_delegate_label(task: &TaskSnapshot) -> Option<String> {
    mux::mux2_lazy(
        task.parent_task_id.is_some(),
        (),
        |_| None,
        |_| {
            mux::mux_opt_lazy(
                task.creator_id.as_deref().map(str::trim),
                |creator| {
                    mux::mux2_lazy(
                        creator.is_empty()
                            || creator.eq_ignore_ascii_case("user")
                            || creator.eq_ignore_ascii_case("human"),
                        (),
                        |_| None,
                        |_| {
                            let row = ha_types::lookup_agent_role_identity_by_key(creator)?;
                            Some(format!("由{}委托", row.display_name))
                        },
                    )
                },
                || task.creator_id.as_deref().and_then(|_| None),
            )
        },
    )
}

fn short_task_title(task: &TaskSnapshot, max_chars: usize) -> String {
    let raw = task.title.trim();
    let clipped: String = raw.chars().take(max_chars).collect();
    mux::mux2_owned(
        raw.chars().count() > max_chars,
        format!("{clipped}…"),
        clipped,
    )
}

fn task_telemetry_compact_str(tele: Option<&TaskLiveTelemetry>) -> Option<String> {
    let t = tele?;
    let mut parts = Vec::with_capacity(2);
    let last_in = t.last_request_input_tokens;
    let last_cached = t.last_request_cached_input_tokens;
    let cache = mux::mux2_lazy(
        last_in > 0 && last_cached > 0,
        (),
        |_| fmt_cache_pct_int(last_cached, last_in),
        |_| fmt_cache_pct_int(t.cached_input_tokens, t.input_tokens),
    );
    ha_types::circuit_ops::on_some(cache, |pct| parts.push(format!("命中 {pct}")));
    ha_types::circuit_ops::on_some(
        t.token_speed_tps()
            .map(crate::store::format_token_speed_label)
            .filter(|s| !s.is_empty()),
        |spd| parts.push(spd),
    );
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn build_session_hierarchy_trees<'a>(
    vm: &StreamCanvasViewModel<'a>,
    live_tasks: &[&'a TaskSnapshot],
) -> Vec<SessionHierarchyNode<'a>> {
    use std::collections::{BTreeMap, BTreeSet};

    let id_set: BTreeSet<&str> = live_tasks.iter().map(|t| t.task_id.as_str()).collect();
    let mut children_map: BTreeMap<&str, Vec<&'a TaskSnapshot>> = BTreeMap::new();
    let mut external_anchors: BTreeMap<&str, (&'a TaskSnapshot, Vec<&'a TaskSnapshot>)> =
        BTreeMap::new();
    let mut roots: Vec<&'a TaskSnapshot> = Vec::new();

    for task in live_tasks.iter().copied() {
        let parent_id = task
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|pid| !pid.is_empty() && *pid != task.task_id.as_str());
        let is_root = mux::mux_opt_lazy(
            parent_id,
            |pid| {
                mux::mux2_lazy(
                    id_set.contains(pid),
                    (),
                    |_| {
                        children_map.entry(pid).or_default().push(task);
                        false
                    },
                    |_| {
                        mux::mux_opt_lazy(
                            vm.sse_store.get_task(pid),
                            |ext_parent| {
                                external_anchors
                                    .entry(ext_parent.task_id.as_str())
                                    .or_insert_with(|| (ext_parent, Vec::new()))
                                    .1
                                    .push(task);
                                false
                            },
                            || true,
                        )
                    },
                )
            },
            || true,
        );
        mux::mux2_lazy(is_root, (), |_| roots.push(task), |_| ());
    }

    let sort_slice = |list: &mut Vec<&'a TaskSnapshot>| {
        list.sort_by(|a, b| {
            let a_work = session_task_is_working(vm, a);
            let b_work = session_task_is_working(vm, b);
            b_work
                .cmp(&a_work)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
    };
    for kids in children_map.values_mut() {
        sort_slice(kids);
    }

    fn build_node<'a>(
        task: &'a TaskSnapshot,
        is_external_anchor: bool,
        children_map: &BTreeMap<&str, Vec<&'a TaskSnapshot>>,
        visited: &mut BTreeSet<&'a str>,
        depth: usize,
    ) -> SessionHierarchyNode<'a> {
        let mut children = Vec::new();
        mux::mux2_lazy(
            depth < 8,
            (),
            |_| {
                mux::mux_opt_lazy(
                    children_map.get(task.task_id.as_str()),
                    |kids| {
                        for kid in kids.iter().copied() {
                            mux::mux2_lazy(
                                visited.insert(kid.task_id.as_str()),
                                (),
                                |_| {
                                    children.push(build_node(
                                        kid,
                                        false,
                                        children_map,
                                        visited,
                                        depth + 1,
                                    ));
                                },
                                |_| (),
                            );
                        }
                    },
                    || (),
                );
            },
            |_| (),
        );
        SessionHierarchyNode {
            task,
            is_external_anchor,
            children,
        }
    }

    let mut visited: BTreeSet<&'a str> = BTreeSet::new();
    let mut forest: Vec<SessionHierarchyNode<'a>> = Vec::new();

    sort_slice(&mut roots);
    for root in roots {
        mux::mux2_lazy(
            visited.insert(root.task_id.as_str()),
            (),
            |_| forest.push(build_node(root, false, &children_map, &mut visited, 0)),
            |_| (),
        );
    }
    for (_, (ext_parent, mut kids)) in external_anchors {
        sort_slice(&mut kids);
        let mut children = Vec::new();
        for kid in kids {
            mux::mux2_lazy(
                visited.insert(kid.task_id.as_str()),
                (),
                |_| {
                    children.push(build_node(kid, false, &children_map, &mut visited, 1));
                },
                |_| (),
            );
        }
        mux::mux2_lazy(
            !children.is_empty(),
            (),
            |_| {
                forest.push(SessionHierarchyNode {
                    task: ext_parent,
                    is_external_anchor: true,
                    children,
                });
            },
            |_| (),
        );
    }
    forest.sort_by(|a, b| {
        let a_has_kids = !a.children.is_empty();
        let b_has_kids = !b.children.is_empty();
        let a_work = session_task_is_working(vm, a.task)
            || a.children.iter().any(|c| session_task_is_working(vm, c.task));
        let b_work = session_task_is_working(vm, b.task)
            || b.children.iter().any(|c| session_task_is_working(vm, c.task));
        b_has_kids
            .cmp(&a_has_kids)
            .then_with(|| b_work.cmp(&a_work))
            .then_with(|| a.is_external_anchor.cmp(&b.is_external_anchor))
            .then_with(|| b.task.updated_at.cmp(&a.task.updated_at))
    });
    forest
}

fn collect_tree_flat_tasks<'a>(nodes: &[SessionHierarchyNode<'a>], out: &mut Vec<&'a TaskSnapshot>) {
    for node in nodes {
        mux::mux2_lazy(
            !node.is_external_anchor,
            (),
            |_| out.push(node.task),
            |_| (),
        );
        collect_tree_flat_tasks(&node.children, out);
    }
}

fn count_descendants(node: &SessionHierarchyNode<'_>) -> (usize, usize, bool) {
    let mut total = 0usize;
    let mut running = 0usize;
    for child in &node.children {
        total += 1;
        mux::mux2_lazy(
            child.task.status == ha_types::TaskStatus::Running,
            (),
            |_| running += 1,
            |_| (),
        );
        let (ct, cr, _) = count_descendants(child);
        total += ct;
        running += cr;
    }
    (total, running, total > 0)
}

fn render_hierarchy_row_relations(
    vm: &StreamCanvasViewModel<'_>,
    node: &SessionHierarchyNode<'_>,
    live_ids: &std::collections::BTreeSet<&str>,
    downstream_counts: &std::collections::BTreeMap<&str, usize>,
) -> String {
    let task = node.task;
    let mut chips: Vec<String> = Vec::new();
    let (desc_total, desc_running, has_desc) = count_descendants(node);
    mux::mux2_lazy(has_desc, (), |_| {
        chips.push(format!(
            r#"<span class="session-tree-rel-chip">管理 {desc_running}/{desc_total} 个子任务</span>"#
        ));
    }, |_| ());
    ha_types::circuit_ops::on_some(origin_delegate_label(task), |origin| {
        chips.push(format!(
            r#"<span class="session-tree-rel-chip">{}</span>"#,
            escape_html(&origin)
        ));
    });
    for dep_id in &task.depends_on {
        let dep_task = vm.sse_store.get_task(dep_id);
        let label = dep_task
            .map(|dt| format!("依赖: {}", short_task_title(dt, 16)))
            .unwrap_or_else(|| format!("依赖: {dep_id}"));
        let attr = mux::mux2(
            live_ids.contains(dep_id.as_str()),
            "data-focus-worker",
            "data-drill-task",
        );
        chips.push(format!(
            r#"<span class="session-tree-rel-chip" {attr}="{}">{}</span>"#,
            escape_html(dep_id),
            escape_html(&label)
        ));
    }
    ha_types::circuit_ops::on_some(
        downstream_counts.get(task.task_id.as_str()).copied(),
        |down_cnt| {
            mux::mux2_lazy(down_cnt > 0, (), |_| {
                chips.push(format!(
                    r#"<span class="session-tree-rel-chip">被 {down_cnt} 个下游等待</span>"#
                ));
            }, |_| ());
        },
    );
    mux::mux2_owned(
        chips.is_empty(),
        String::new(),
        format!(r#"<span class="session-tree-rel">{}</span>"#, chips.join("")),
    )
}

fn render_hierarchy_tree_row(
    vm: &StreamCanvasViewModel<'_>,
    node: &SessionHierarchyNode<'_>,
    click_attr: &str,
    live_ids: &std::collections::BTreeSet<&str>,
    downstream_counts: &std::collections::BTreeMap<&str, usize>,
) -> String {
    let task = node.task;
    let tid = escape_html(&task.task_id);
    let title = escape_html(task.title.trim());
    let note = escape_html(&worker_overview_note(task));
    let (_, role_badge) = resolve_task_role_badge(task);
    let dot = session_task_dot(vm, task);
    let status = escape_html(session_task_status(vm, task));
    let rel_html = render_hierarchy_row_relations(vm, node, live_ids, downstream_counts);
    let tele_html = task_telemetry_compact_str(vm.task_live_telemetry.get(&task.task_id))
        .map(|s| format!(r#"<span class="session-overview-telemetry">{}</span>"#, escape_html(&s)))
        .unwrap_or_default();
    let row_attr = mux::mux2(node.is_external_anchor, "data-drill-task", click_attr);
    let row_cls = mux::mux2(
        node.is_external_anchor,
        "session-tree-anchor-row",
        "session-overview-row",
    );
    format!(
        r#"<button type="button" class="{row_cls}" {row_attr}="{tid}"><span class="dot {dot}" aria-hidden="true"></span><span class="session-overview-main"><span class="session-tree-head-line"><span class="session-overview-title">{title}</span><span class="session-overview-role">{role}</span></span>{rel_html}<span class="session-overview-note">{note}</span></span><span class="session-overview-right">{tele_html}<span class="session-overview-status">{status}</span></span></button>"#,
        role = escape_html(role_badge),
    )
}

fn render_hierarchy_tree_children(
    vm: &StreamCanvasViewModel<'_>,
    children: &[SessionHierarchyNode<'_>],
    depth: usize,
    click_attr: &str,
    live_ids: &std::collections::BTreeSet<&str>,
    downstream_counts: &std::collections::BTreeMap<&str, usize>,
) -> String {
    mux::mux2_lazy(
        children.is_empty(),
        (),
        |_| String::new(),
        |_| {
            let mut out = String::from(r#"<div class="session-tree-children" role="group">"#);
            let total = children.len();
            for (idx, child) in children.iter().enumerate() {
                let is_last = mux::mux2(idx + 1 == total, "true", "false");
                let child_state = session_task_dot(vm, child.task);
                out.push_str(&format!(
                    r#"<div class="session-tree-branch" data-tree-depth="{depth}" data-last-child="{is_last}" data-tree-state="{child_state}"><span class="tree-join-node is-{child_state}" aria-hidden="true"></span>"#
                ));
                out.push_str(&render_hierarchy_tree_row(
                    vm,
                    child,
                    click_attr,
                    live_ids,
                    downstream_counts,
                ));
                out.push_str(&render_hierarchy_tree_children(
                    vm,
                    &child.children,
                    depth + 1,
                    click_attr,
                    live_ids,
                    downstream_counts,
                ));
                out.push_str("</div>");
            }
            out.push_str("</div>");
            out
        },
    )
}

fn render_session_hierarchy_tree_html(
    vm: &StreamCanvasViewModel<'_>,
    forest: &[SessionHierarchyNode<'_>],
    live_tasks: &[&TaskSnapshot],
    click_attr: &str,
    empty_label: &str,
) -> String {
    mux::mux2_lazy(
        forest.is_empty(),
        (),
        |_| format!(r#"<div class="session-empty-overview">{empty_label}</div>"#),
        |_| {
            let live_ids: std::collections::BTreeSet<&str> =
                live_tasks.iter().map(|t| t.task_id.as_str()).collect();
            let mut downstream_counts: std::collections::BTreeMap<&str, usize> =
                std::collections::BTreeMap::new();
            for t in live_tasks {
                for dep in &t.depends_on {
                    *downstream_counts.entry(dep.as_str()).or_insert(0) += 1;
                }
            }
            let mut out = String::from(r#"<div class="session-tree-list">"#);
            for root in forest {
                let root_id = escape_html(&root.task.task_id);
                let has_kids = mux::mux2(root.children.is_empty(), "false", "true");
                out.push_str(&format!(
                    r#"<div class="session-tree-group" data-tree-root="{root_id}" data-has-children="{has_kids}">"#
                ));
                out.push_str(&render_hierarchy_tree_row(
                    vm,
                    root,
                    click_attr,
                    &live_ids,
                    &downstream_counts,
                ));
                out.push_str(&render_hierarchy_tree_children(
                    vm,
                    &root.children,
                    1,
                    click_attr,
                    &live_ids,
                    &downstream_counts,
                ));
                out.push_str("</div>");
            }
            out.push_str("</div>");
            out
        },
    )
}

fn render_worker_focus_telemetry_bar(tele: Option<&TaskLiveTelemetry>) -> String {
    mux::mux_opt_lazy(
        tele,
        |t| {
            let mut parts: Vec<String> = Vec::new();
            let last_in = t.last_request_input_tokens;
            let last_cached = t.last_request_cached_input_tokens;
            let cache_pct = mux::mux2_lazy(
                last_in > 0 && last_cached > 0,
                (),
                |_| fmt_cache_pct_int(last_cached, last_in),
                |_| fmt_cache_pct_int(t.cached_input_tokens, t.input_tokens),
            );
            ha_types::circuit_ops::on_some(cache_pct, |pct| {
                parts.push(format!(r#"<span>缓存命中 <strong>{}</strong></span>"#, escape_html(&pct)));
            });
            ha_types::circuit_ops::on_some(
                t.token_speed_tps()
                    .map(crate::store::format_token_speed_label)
                    .filter(|s| !s.is_empty()),
                |spd| {
                    parts.push(format!(r#"<span>速度 <strong>{}</strong></span>"#, escape_html(&spd)));
                },
            );
            mux::mux2_lazy(last_in > 0, (), |_| {
                parts.push(format!(
                    r#"<span>上下文 <strong>{}</strong></span>"#,
                    escape_html(&fmt_compact_tokens_int(last_in))
                ));
            }, |_| ());
            mux::mux2_lazy(!t.model.trim().is_empty(), (), |_| {
                let model_short: String = t.model.trim().chars().take(28).collect();
                parts.push(format!(r#"<span>模型 <strong>{}</strong></span>"#, escape_html(&model_short)));
            }, |_| ());
            mux::mux2_owned(
                parts.is_empty(),
                String::new(),
                format!(r#"<div class="session-focus-telemetry">{}</div>"#, parts.join("")),
            )
        },
        String::new,
    )
}

fn render_worker_focus_rel_chip(
    target: &TaskSnapshot,
    live_ids: &std::collections::BTreeSet<&str>,
    prefix: &str,
) -> String {
    let (_, role_badge) = resolve_task_role_badge(target);
    let attr = mux::mux2(
        live_ids.contains(target.task_id.as_str()),
        "data-focus-worker",
        "data-drill-task",
    );
    let text = format!("{prefix}{role_badge} · {}", short_task_title(target, 22));
    format!(
        r#"<button type="button" class="session-tree-rel-chip" {attr}="{}">{}</button>"#,
        escape_html(&target.task_id),
        escape_html(&text)
    )
}

fn render_worker_focus_relations_panel(
    vm: &StreamCanvasViewModel<'_>,
    task: &TaskSnapshot,
    live_tasks: &[&TaskSnapshot],
) -> String {
    let live_ids: std::collections::BTreeSet<&str> =
        live_tasks.iter().map(|t| t.task_id.as_str()).collect();
    let mut rows: Vec<String> = Vec::new();

    // Parent
    let parent_chip = task
        .parent_task_id
        .as_deref()
        .map(str::trim)
        .filter(|pid| !pid.is_empty())
        .and_then(|pid| vm.sse_store.get_task(pid))
        .map(|pt| render_worker_focus_rel_chip(pt, &live_ids, ""))
        .or_else(|| {
            origin_delegate_label(task).map(|o| {
                format!(r#"<span class="session-tree-rel-chip">{}</span>"#, escape_html(&o))
            })
        })
        .unwrap_or_else(|| r#"<span class="session-tree-rel-chip">顶层任务</span>"#.to_string());
    rows.push(format!(
        r#"<div class="session-focus-rel-row"><span class="session-focus-rel-label">上级</span>{parent_chip}</div>"#
    ));

    // Siblings
    mux::mux_opt_lazy(
        task.parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        |pid| {
            let siblings: Vec<&TaskSnapshot> = live_tasks
                .iter()
                .copied()
                .filter(|t| t.task_id != task.task_id && t.parent_task_id.as_deref() == Some(pid))
                .collect();
            mux::mux2_lazy(siblings.is_empty(), (), |_| (), |_| {
                let chips = siblings
                    .iter()
                    .map(|s| render_worker_focus_rel_chip(s, &live_ids, ""))
                    .collect::<Vec<_>>()
                    .join("");
                rows.push(format!(
                    r#"<div class="session-focus-rel-row"><span class="session-focus-rel-label">同级并行</span>{chips}</div>"#
                ));
            });
        },
        || (),
    );

    // Upstream depends_on
    mux::mux2_lazy(task.depends_on.is_empty(), (), |_| (), |_| {
        let chips = task
            .depends_on
            .iter()
            .map(|dep_id| {
                mux::mux_opt_lazy(
                    vm.sse_store.get_task(dep_id),
                    |dt| render_worker_focus_rel_chip(dt, &live_ids, "前置 "),
                    || {
                        format!(
                            r#"<span class="session-tree-rel-chip">{}</span>"#,
                            escape_html(dep_id)
                        )
                    },
                )
            })
            .collect::<Vec<_>>()
            .join("");
        rows.push(format!(
            r#"<div class="session-focus-rel-row"><span class="session-focus-rel-label">前置依赖</span>{chips}</div>"#
        ));
    });

    // Downstream tasks depending on this task
    let downstream: Vec<&TaskSnapshot> = live_tasks
        .iter()
        .copied()
        .filter(|t| t.depends_on.iter().any(|d| d == &task.task_id))
        .collect();
    mux::mux2_lazy(downstream.is_empty(), (), |_| (), |_| {
        let chips = downstream
            .iter()
            .map(|d| render_worker_focus_rel_chip(d, &live_ids, "下游 "))
            .collect::<Vec<_>>()
            .join("");
        rows.push(format!(
            r#"<div class="session-focus-rel-row"><span class="session-focus-rel-label">下游依赖</span>{chips}</div>"#
        ));
    });

    // Direct children
    let children: Vec<&TaskSnapshot> = live_tasks
        .iter()
        .copied()
        .filter(|t| t.parent_task_id.as_deref() == Some(task.task_id.as_str()))
        .collect();
    mux::mux2_lazy(children.is_empty(), (), |_| (), |_| {
        let chips = children
            .iter()
            .map(|c| render_worker_focus_rel_chip(c, &live_ids, ""))
            .collect::<Vec<_>>()
            .join("");
        rows.push(format!(
            r#"<div class="session-focus-rel-row"><span class="session-focus-rel-label">下级子任务</span>{chips}</div>"#
        ));
    });

    format!(r#"<div class="session-focus-relations">{}</div>"#, rows.join(""))
}

fn render_worker_focus_card(
    vm: &StreamCanvasViewModel<'_>,
    task: &TaskSnapshot,
    live_tasks: &[&TaskSnapshot],
) -> String {
    let tid = escape_html(&task.task_id);
    let title = escape_html(task.title.trim());
    let full_note = escape_html(&worker_full_note(task));
    let (_, role_badge) = resolve_task_role_badge(task);
    let dot = session_task_dot(vm, task);
    let status = escape_html(session_task_status(vm, task));
    let back = render_chip_btn(&ChipBtn::attr("← 返回 Workers 概览", "data-session-subview", "workers", false));
    let stop_btn = mux::mux2_lazy(
        session_task_is_overview_live(vm, task),
        &tid,
        |tid| {
            format!(
                r#"<button type="button" class="mini-pill-action is-danger" data-task-act="stop" data-tid="{tid}" aria-label="停止该 Worker">停止</button>"#
            )
        },
        |_| String::new(),
    );
    let drill_btn = format!(
        r#"<button type="button" class="mini-pill-action is-primary" data-drill-task="{tid}">查看轨迹 ›</button>"#
    );
    let telemetry_bar = render_worker_focus_telemetry_bar(vm.task_live_telemetry.get(&task.task_id));
    let relations_panel = render_worker_focus_relations_panel(vm, task, live_tasks);
    format!(
        r#"<div class="session-focus-card"><div class="session-focus-head"><div class="session-focus-main"><div class="session-focus-title"><span class="dot {dot}" aria-hidden="true"></span>{title}</div><div class="session-focus-meta">{role} · {status}</div></div>{back}</div>{telemetry_bar}{relations_panel}<div class="session-focus-note">{full_note}</div><div class="session-focus-actions">{drill_btn}{stop_btn}</div></div>"#,
        role = escape_html(role_badge),
    )
}

fn render_session_workers_pane(vm: &StreamCanvasViewModel<'_>) -> String {
    let all_tasks = &vm.session_worker_tasks;
    let listed_tasks: Vec<&TaskSnapshot> = all_tasks
        .iter()
        .copied()
        .filter(|t| !t.archived)
        .collect();
    let live_tasks: Vec<&TaskSnapshot> = listed_tasks
        .iter()
        .copied()
        .filter(|t| session_task_is_overview_live(vm, t))
        .collect();
    let forest = build_session_hierarchy_trees(vm, &listed_tasks);
    let mut ordered_tasks: Vec<&TaskSnapshot> = Vec::with_capacity(listed_tasks.len());
    collect_tree_flat_tasks(&forest, &mut ordered_tasks);

    let working_count = live_tasks.iter().filter(|t| session_task_is_working(vm, t)).count();
    let waiting_count = live_tasks.iter().filter(|t| session_task_is_waiting(vm, t)).count();
    let done_count = all_tasks
        .iter()
        .filter(|t| t.status == ha_types::TaskStatus::Succeeded)
        .count();
    let focus_task = listed_tasks
        .iter()
        .copied()
        .find(|t| t.task_id == vm.active_worker_focus);
    let mut body = String::new();
    body.push_str(r#"<div class="session-subview-head"><div><div class="session-subview-title">Workers 总览</div></div>"#);
    body.push_str(&format!(
        r#"<span class="session-subview-live"><span class="dot live" aria-hidden="true"></span>{working_count} 个 Worker 正在工作</span></div>"#
    ));
    body.push_str(&render_session_stat_summary(working_count, waiting_count, done_count));
    body.push_str(r#"<div class="session-worker-tabs" role="tablist" aria-label="Worker 切换">"#);
    let overview_cls = mux::mux2(
        focus_task.is_none(),
        "session-worker-tab is-active",
        "session-worker-tab",
    );
    body.push_str(&format!(
        r#"<button type="button" class="{overview_cls}" data-session-subview="workers"><span class="dot live" aria-hidden="true"></span>概览</button>"#
    ));
    for task in ordered_tasks.iter().copied() {
        let tid = escape_html(&task.task_id);
        let is_focus = focus_task.is_some_and(|f| f.task_id == task.task_id);
        let cls = mux::mux2(is_focus, "session-worker-tab is-active", "session-worker-tab");
        let (_, role_badge) = resolve_task_role_badge(task);
        let short_title: String = task.title.trim().chars().take(18).collect();
        let label = mux::mux2_owned(
            short_title.is_empty(),
            escape_html(role_badge),
            escape_html(&short_title),
        );
        let dot = session_task_dot(vm, task);
        body.push_str(&format!(
            r#"<button type="button" class="{cls}" data-focus-worker="{tid}"><span class="dot {dot}" aria-hidden="true"></span><span>{label}</span></button>"#
        ));
    }
    body.push_str("</div>");
    let workers_pane_html = mux::mux_opt_lazy(
        focus_task,
        |task| render_worker_focus_card(vm, task, &listed_tasks),
        || {
            render_session_hierarchy_tree_html(
                vm,
                &forest,
                &listed_tasks,
                "data-focus-worker",
                "当前没有派出的 Worker",
            )
        },
    );
    body.push_str(&workers_pane_html);
    body
}

fn render_session_orchestrator_pane(vm: &StreamCanvasViewModel<'_>) -> String {
    let all_tasks = &vm.session_worker_tasks;
    let live_tasks: Vec<&TaskSnapshot> = all_tasks
        .iter()
        .copied()
        .filter(|t| session_task_is_overview_live(vm, t))
        .collect();
    let forest = build_session_hierarchy_trees(vm, &live_tasks);
    let working_count = live_tasks.iter().filter(|t| session_task_is_working(vm, t)).count();
    let waiting_count = live_tasks.iter().filter(|t| session_task_is_waiting(vm, t)).count();
    let done_count = all_tasks
        .iter()
        .filter(|t| t.status == ha_types::TaskStatus::Succeeded)
        .count();
    let mut body = String::new();
    body.push_str(r#"<div class="session-subview-head"><div><div class="session-subview-title">编排总览</div></div>"#);
    body.push_str(&format!(
        r#"<span class="session-subview-live"><span class="dot live" aria-hidden="true"></span>{working_count} 个任务正在执行</span></div>"#
    ));
    body.push_str(&render_session_stat_summary(working_count, waiting_count, done_count));
    body.push_str(&render_session_hierarchy_tree_html(
        vm,
        &forest,
        &live_tasks,
        "data-drill-task",
        "当前没有编排任务",
    ));
    body
}

fn render_session_subview_pane(
    vm: &StreamCanvasViewModel<'_>,
    key: &str,
    inner: String,
) -> String {
    let is_act = vm.session_subview == key;
    let cls = mux::mux2(is_act, "session-pane is-active", "session-pane");
    format!(
        r#"<div class="{cls}" data-session-pane="{key}"><div class="session-subview-scroll"><div class="session-subview-inner">{inner}</div></div></div>"#
    )
}

fn render_chat_body(vm: &StreamCanvasViewModel<'_>) -> String {
    let mut out = String::new();
    out.push_str(&mux::mux2_lazy(vm.has_older_chat, (), |_| {
            format!(
                r#"<div style="display:flex;justify-content:center;margin-bottom:14px;">{}</div>"#,
                render_chip_btn(&ChipBtn::attr("↑ 加载更早历史对话", "data-ui-act", "load-older-chat", false))
            )
        }, |_| String::new()));
    out.push_str(&mux::mux2_lazy(
        vm.turns.is_empty(),
        (),
        |_| {
            mux::mux_opt_lazy(
                vm.active_chat_error,
                |err_msg| {
                    let msg = format!("会话历史加载失败（{err_msg}）");
                    format!(
                        r#"{}<div style="display:flex;justify-content:center;margin-top:8px;">{}</div>"#,
                        render_empty_group_notice(&msg),
                        render_chip_btn(&ChipBtn::attr(
                            "重新加载",
                            "data-ui-act",
                            "retry-chat-history",
                            false,
                        ))
                    )
                },
                || {
                    render_empty_group_notice(mux::mux2(
                        vm.live_hydrating || vm.active_chat_loading,
                        "正在加载会话历史...",
                        "当前会话暂无对话消息 · 在下方输入框发送指令即可直接与守护进程交互",
                    ))
                },
            )
        },
        |_| String::new(),
    ));
    out.push_str(&render_scene_approvals(vm));
    for turn in vm.turns {
        out.push_str(&render_turn_block(vm, turn));
    }
    for qp in vm.queued_prompts {
        let qid = escape_html(&qp.id);
        out.push_str(&format!(
            r#"<article class="stream-turn-block is-queued" data-queued-turn="{qid}" style="margin-bottom:16px;"><div class="user-bubble-row" style="display:flex;flex-direction:column;align-items:flex-end;gap:4px;"><span class="v2-queued-tag">排队待发</span><div class="user-bubble is-queued">{}</div></div></article>"#,
            escape_html(&qp.text)
        ));
    }
    out.push_str(&mux::mux2_lazy(
        vm.scene == PrimaryScene::ProjectExplicitSession && vm.project_history_count > 0,
        vm,
        render_inline_history_fold,
        |_| String::new(),
    ));
    out.push_str(&render_active_live_inline_turns(vm));
    out
}

fn render_inline_history_fold(vm: &StreamCanvasViewModel<'_>) -> String {
    let fold_key = format!("chat_history:{}", vm.active_agent_key);
    let fold_key_esc = escape_html(&fold_key);
    let is_open = vm.folds.is_open(&fold_key);
    let (badge_lbl, badge_arrow) = mux::mux2(is_open, ("收起", "▾"), ("展开", "▸"));
    let open_cls = mux::mux2(is_open, " is-open", "");
    let body_html = mux::mux2_lazy(
        is_open,
        (vm, fold_key_esc.as_str()),
        |(vm, fold_key_esc)| {
            let tree = build_task_tree_nodes(&vm.project_history_tasks);
            let mut body = String::from(r#"<div class="v2-chat-history-body">"#);
            for node in &tree {
                body.push_str(&render_history_task_tree_item_html(node, vm.folds));
            }
            body.push_str(&format!(
                r#"<div class="v2-chat-history-foot"><button type="button" class="v2-chat-history-collapse-btn" data-toggle-fold="{fold_key_esc}">收起历史任务 ▴</button></div></div>"#
            ));
            body
        },
        |_| String::new(),
    );
    format!(
        r#"<section class="v2-chat-history-fold{open_cls}" data-chat-history-fold="1"><div class="v2-chat-history-head"><button type="button" class="v2-chat-history-toggle" data-toggle-fold="{fold_key_esc}" aria-expanded="{is_open}"><span class="v2-chat-history-label">已完成任务（{} 项）</span><span class="v2-fold-pill{open_cls}" aria-hidden="true"><span class="v2-fold-badge-lbl">{badge_lbl}</span><span class="v2-fold-badge-arrow">{badge_arrow}</span></span></button><button type="button" class="v2-chat-history-panel-link" data-goto-panel="history">查看任务历史 ›</button></div>{body_html}</section>"#,
        vm.project_history_count
    )
}

fn emit_stream_html(vm: StreamCanvasViewModel<'_>) -> Result<String, String> {
    let mut out = String::with_capacity(9600);
    out.push_str(r#"<div class="session-stream-region" id="ha-stream-region">"#);
    let show_session_views = vm.scene != PrimaryScene::ImplicitReadonlyDrill;
    let toolbar_cls = "session-view-toolbar";
    mux::mux2_lazy(
        show_session_views,
        (),
        |_| {
            out.push_str(&format!(r#"<div class="{toolbar_cls}">"#));
            out.push_str(&render_session_subview_tabs(&vm));
            out.push_str("</div>");
        },
        |_| (),
    );
    out.push_str(r#"<div class="session-panes">"#);
    let interactive_cls = mux::mux2(
        !show_session_views || vm.session_subview == "interactive",
        "session-pane is-active",
        "session-pane",
    );
    out.push_str(&format!(
        r#"<div class="{interactive_cls}" data-session-pane="interactive"><div class="session-scroll-host"><div class="session-scroll" id="ha-stream-scroll"><div class="chat-feed" id="chat-feed">"#
    ));
    out.push_str(&render_scene_head(&vm));

    out.push_str(&mux::mux2_lazy(
        vm.session_strip_visible,
        &vm,
        |vm| {
            let q = vm.session_filter_query.trim().to_ascii_lowercase();
            let filtered: Vec<&crate::store::ChatSessionSummary> = vm
                .session_strip_items
                .iter()
                .filter(|s| {
                    q.is_empty()
                        || s.title.to_ascii_lowercase().contains(&q)
                        || s.session_id.to_ascii_lowercase().contains(&q)
                })
                .take(12)
                .collect();
            let mut strip = String::from(
                r#"<div class="v2-sess-strip" aria-label="最近会话筛选"><div class="v2-sess-chips">"#,
            );
            for s in filtered {
                let is_act = s.session_id == vm.active_session_id;
                let act_cls = mux::mux2(is_act, " is-active", "");
                let label = mux::mux2(
                    s.is_main && vm.session_strip_is_ceo,
                    "主会话",
                    mux::mux2(s.title.trim().is_empty(), s.session_id.as_str(), s.title.as_str()),
                );
                let dot = mux::mux2(s.has_live_task, r#"<span class="dot live"></span>"#, "");
                let ingress_tag = mux::mux2(
                    !vm.session_strip_is_ceo
                        && vm.session_strip_items.len() > 1
                        && s.accepts_external_ingress,
                    r#"<span class="v2-sess-ingress-tag" title="当前唯一外部接收会话" style="margin-left:5px;padding:0 5px;border-radius:999px;font-size:10px;border:1px solid var(--line-2);opacity:0.85;">外部接收</span>"#,
                    "",
                );
                let arch = mux::mux2_lazy(
                    !s.is_main || !vm.session_strip_is_ceo,
                    s,
                    |s| {
                        format!(
                            r#"<button type="button" class="v2-sess-chip-arch" data-archive-chat-session="{}" data-chat-agent-key="{}" aria-label="归档会话" title="归档会话">×</button>"#,
                            escape_html(&s.session_id),
                            escape_html(vm.active_agent_key),
                        )
                    },
                    |_| String::new(),
                );
                strip.push_str(&format!(
                    r#"<div class="v2-sess-chip{act_cls}"><button type="button" class="v2-sess-chip-btn" data-select-chat-session="{}" data-chat-agent-key="{}">{dot}<span>{}</span>{ingress_tag}</button>{arch}</div>"#,
                    escape_html(&s.session_id),
                    escape_html(vm.active_agent_key),
                    escape_html(label),
                ));
            }
            strip.push_str("</div>");
            strip.push_str(&mux::mux2_lazy(
                vm.session_strip_items.len() > 5,
                vm,
                |vm| {
                    format!(
                        r#"<input type="search" class="v2-sess-filter" data-session-filter-input="1" placeholder="筛选会话…" value="{}" aria-label="筛选会话" />"#,
                        escape_html(vm.session_filter_query),
                    )
                },
                |_| String::new(),
            ));
            strip.push_str("</div>");
            let cur_non_ingress = (!vm.session_strip_is_ceo)
                .then(|| {
                    let active = vm
                        .session_strip_items
                        .iter()
                        .find(|s| s.session_id == vm.active_session_id)?;
                    let other_ingress = vm
                        .session_strip_items
                        .iter()
                        .find(|s| s.accepts_external_ingress && s.session_id != vm.active_session_id)?;
                    (!active.accepts_external_ingress).then_some(other_ingress)
                })
                .flatten();
            strip.push_str(&mux::mux_opt_lazy(
                cur_non_ingress,
                |ing| {
                    let ing_title = mux::mux2(
                        ing.title.trim().is_empty(),
                        ing.session_id.as_str(),
                        ing.title.as_str(),
                    );
                    format!(
                        r#"<div class="context-notice-pill v2-ingress-readonly-banner" role="status" style="margin-bottom:12px;padding:8px 12px;border-radius:10px;background:var(--surface);border:1px solid var(--line-1);display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;"><span>历史会话（只读）· 当前外部接收由「{}」负责</span><button type="button" class="mini-pill-action" data-revive-chat-session="{}" data-chat-agent-key="{}">复活并接管外部接收</button></div>"#,
                        escape_html(ing_title),
                        escape_html(vm.active_session_id),
                        escape_html(vm.active_agent_key),
                    )
                },
                String::new,
            ));
            strip
        },
        |_| String::new(),
    ));

    out.push_str(&mux::mux_opt_lazy(
        vm.startup_gate_reason,
        |gate_reason| {
            format!(
                r#"<div class="group-box" style="margin-bottom:14px;padding:12px 14px;border-color:color-mix(in srgb, var(--status-danger) 45%, transparent);"><div style="margin-bottom:6px;">{}</div><div style="font-size:13px;color:var(--text);line-height:1.55;margin-bottom:10px;">{}</div><div style="display:flex;gap:8px;"><button type="button" class="mini-pill-action" data-bop="runtime:global:resolve_startup_gate" data-bop-arg1="true" style="background:var(--text);color:var(--bg);font-weight:650;">继续恢复推理</button><button type="button" class="mini-pill-action" data-bop="runtime:global:resolve_startup_gate" data-bop-arg1="false">暂不推理（保持空闲）</button></div></div>"#,
                render_dot_label(DotSemantic::Abnormal, "启动推理门禁（重启风暴保护）", true),
                escape_html(gate_reason)
            )
        },
        String::new,
    ));

    out.push_str(&mux::mux_opt_lazy(
        vm.status_error_notice,
        |notice| {
            format!(
                r#"<div class="context-notice-pill" role="alert" style="margin-bottom:10px;padding:8px 10px;border-radius:7px;background:var(--surface);border:1px solid var(--line-1);display:flex;align-items:center;justify-content:space-between;gap:10px;"><span style="min-width:0;overflow-wrap:anywhere;">{}</span><button type="button" class="mini-pill-action" data-bop="client:notice:dismiss" aria-label="关闭提示" title="关闭提示" style="flex-shrink:0;">关闭</button></div>"#,
                render_dot_label(DotSemantic::Abnormal, notice, true)
            )
        },
        String::new,
    ));

    out.push_str(&mux::mux_opt_lazy(
        vm.status_notice,
        |notice| {
            format!(
                r#"<div class="context-notice-pill" role="status" style="margin-bottom:10px;padding:8px 10px;border-radius:7px;background:var(--surface);border:1px solid var(--line-1);display:flex;align-items:center;justify-content:space-between;gap:10px;"><span style="min-width:0;overflow-wrap:anywhere;">{}</span><button type="button" class="mini-pill-action" data-bop="client:notice:dismiss" aria-label="关闭提示" title="关闭提示" style="flex-shrink:0;">关闭</button></div>"#,
                render_dot_label(DotSemantic::Normal, notice, true)
            )
        },
        String::new,
    ));

    out.push_str(&mux::mux2_lazy(
        vm.scene == PrimaryScene::ImplicitReadonlyDrill,
        &vm,
        |vm| render_drill_detail_view(vm),
        |vm| render_chat_body(vm),
    ));

    let jump_cls = mux::mux2(
        vm.show_scroll_jump_pill,
        "scroll-jump-pill is-visible",
        "scroll-jump-pill",
    );
    let unread_suffix = mux::mux2_lazy(vm.unread_below_count > 0, vm.unread_below_count, |n| format!(" ({n} 条新进展)"), |_| String::new());
    out.push_str(r#"</div><div class="active-tasks" id="active-tasks">"#);
    out.push_str(&render_bottom_live_run_zone(&vm));
    out.push_str(&format!(
        r#"</div><button type="button" id="ha-scroll-jump-pill" class="{jump_cls}" data-ui-act="jump-bottom">↓ 回到底部{}</button></div></div></div>"#,
        escape_html(&unread_suffix)
    ));
    mux::mux2_lazy(
        show_session_views,
        (),
        |_| {
            out.push_str(&render_session_subview_pane(
                &vm,
                "orchestrator",
                render_session_orchestrator_pane(&vm),
            ));
            out.push_str(&render_session_subview_pane(
                &vm,
                "workers",
                render_session_workers_pane(&vm),
            ));
            out.push_str(&render_session_subview_pane(
                &vm,
                "board",
                vm.embedded_board_html.clone(),
            ));
        },
        |_| (),
    );
    out.push_str("</div></div>");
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

pub const CHIP_CHAIN_UI_V2_BORDERLESS_STREAM_CIRCUIT: ChipChainSpec<2> = ChipChainSpec::new(
    "UiV2BorderlessStreamCircuit",
    "ui_v2_store_ref",
    "borderless_stream_html",
    [
        ChipStepSpec::new("ui_l0_view_guard", "ui_v2_store_ref", "stream_canvas_vm", Effect::Pure),
        ChipStepSpec::new("ui_l0_dom_projection", "stream_canvas_vm", "borderless_stream_html", Effect::Pure),
    ],
);

pub fn ui_v2_borderless_stream_circuit<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, BorderlessStreamCircuitReq<'a>, String> {
    Chain2::new(
        &CHIP_CHAIN_UI_V2_BORDERLESS_STREAM_CIRCUIT,
        ui_l0_view_guard,
        ui_l0_dom_projection,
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
        assert!(ceo_html.contains("CEO 独立会话"));
        assert!(!ceo_html.contains("(global:ceo)"));
        // Cross-project pulse tiles belong in Overview/Board, never mixed into CEO's session canvas.
        assert!(!ceo_html.contains("项目实时态势"));
        assert!(!ceo_html.contains("ceo-tile-grid"));
        assert!(!ceo_html.contains(r#"data-toggle-fold="ceo_proj_tile:humanagent""#));
        assert!(ceo_html.contains("跨机项目实时脉冲"));
        assert!(ceo_html.contains(r#"data-session-subview="board""#));

        store
            .apply_action(UiV2Action::SelectProject {
                project_id: "humanagent".into(),
            })
            .unwrap();
        let proj_html = render_borderless_stream_chip(&store).unwrap();
        assert!(proj_html.contains("session-view-tabs"));
        assert!(proj_html.contains(r#"data-session-subview="interactive""#));
        assert!(proj_html.contains(r#"data-session-subview="workers""#));
        assert!(proj_html.contains(r#"data-session-subview="board""#));
        store
            .apply_action(UiV2Action::SetSessionSubview {
                subview: "board".into(),
            })
            .unwrap();
        let board_tab_html = render_borderless_stream_chip(&store).unwrap();
        assert!(
            board_tab_html.contains(r#"data-session-pane="board""#),
            "board subview pane must be mounted: {board_tab_html}"
        );
        assert!(
            board_tab_html.contains("ha-board-page")
                && board_tab_html.contains("ha-board-stats"),
            "board subview must reuse render_board_panel vertical layout and stats: {board_tab_html}"
        );
        store
            .apply_action(UiV2Action::SetSessionSubview {
                subview: "interactive".into(),
            })
            .unwrap();
        assert!(proj_html.contains("task-worker-chips"));
        assert!(!proj_html.contains("v2-task-dock"));
        assert!(!proj_html.contains("[Worker]"));
        assert!(!proj_html.contains("(explicit)"));
        assert!(proj_html.contains(r#"data-live-tile-task="task-worker-chips""#), "stabilized worker renders as compact tile in steady state: {proj_html}");
        assert!(proj_html.contains("v2-live-breathe-dot"), "{proj_html}");
        store
            .apply_action(UiV2Action::ToggleFold {
                fold_key: "live_tile:task-worker-chips".into(),
            })
            .unwrap();
        let proj_expanded_html = render_borderless_stream_chip(&store).unwrap();
        assert!(proj_expanded_html.contains("v2-live-stream"), "expanded worker tile must render inline progress: {proj_expanded_html}");
        assert!(proj_expanded_html.contains("v2-live-breathe-dot"), "{proj_expanded_html}");
        assert!(proj_expanded_html.contains("v2-live-step-svg is-spinning"), "{proj_expanded_html}");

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

    #[test]
    fn drill_journal_events_are_debug_only_and_hidden_from_normal_session() {
        let mut store = UiV2AppStore::new(392);
        store.task_details.insert(
            "task-journal".into(),
            crate::store::TaskDetailView {
                task_id: "task-journal".into(),
                journal_events: vec![(
                    "task.started · 08:30:00".into(),
                    "task.started".into(),
                )],
                ..Default::default()
            },
        );
        store
            .apply_action(UiV2Action::DrillTask {
                task_id: "task-journal".into(),
            })
            .unwrap();
        let html = render_borderless_stream_chip(&store).unwrap();
        assert!(
            html.contains(r#"class="group-box v2-debug-journal debug-only block""#),
            "journal events must live in a debug-only container"
        );
        assert!(
            html.contains(r#"data-debug-info="运行事件时间线&#10;[task.started · 08:30:00] task.started""#),
            "raw journal events must be attached as debug info only: {html}"
        );
        assert!(
            !html.contains("运行事件时间线 (Journal)"),
            "normal UI must not render raw journal timeline section"
        );
    }

    #[test]
    fn assistant_progress_messages_render_plain_without_conclusion_banner() {
        let mut store = UiV2AppStore::new(392);
        store
            .apply_action(UiV2Action::SelectProject {
                project_id: "humanagent".into(),
            })
            .unwrap();
        let key = store.active_session_slot_key();
        let mut turns = store.session_turns.get(&key).cloned().unwrap_or_default();
        turns.push(ConversationTurnEntry {
            turn_id: "live-seq-1571".into(),
            seq: Some(1571),
            user_prompt: String::new(),
            timestamp_label: "12-24 06:54".into(),
            tool_traces: Vec::new(),
            assistant_markdown: "构建与烟测都通过了，但执行方还没完成安装与真实验收。".into(),
            deliverables: Vec::new(),
            pending_ask: None,
            conclusion_outcome: None,
            conclusion_title: String::new(),
            conclusion_summary: String::new(),
        });
        turns.push(ConversationTurnEntry {
            turn_id: "live-seq-1580".into(),
            seq: Some(1580),
            user_prompt: String::new(),
            timestamp_label: "12-24 07:01".into(),
            tool_traces: Vec::new(),
            assistant_markdown: "本轮任务已停止。".into(),
            deliverables: Vec::new(),
            pending_ask: None,
            conclusion_outcome: Some("stopped".into()),
            conclusion_title: String::new(),
            conclusion_summary: String::new(),
        });
        store.session_turns.insert(key, turns);

        let html = render_borderless_stream_chip(&store).unwrap();
        assert!(html.contains("is-plain-assistant"));
        assert!(html.contains("■ 任务已停止 · 已结束"));
        assert!(!html.contains("✓ 任务已完成 · 正式结案"));
        assert!(!html.contains("— ✓ 本轮任务已正式结案 —"));
    }

    fn test_live_task(tid: &str, title: &str, status: ha_types::TaskStatus) -> TaskSnapshot {
        serde_json::from_value(serde_json::json!({
            "taskId": tid,
            "title": title,
            "directive": title,
            "agentKey": "global:ceo",
            "ownerEpoch": 1,
            "status": status,
            "createdAt": "2026-12-24T00:00:00Z",
            "updatedAt": "2026-12-24T00:00:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn live_turn_defaults_collapsed_with_pure_thinking_and_parsed_running_tool_step() {
        let mut store = UiV2AppStore::new(1360);
        store.scene = PrimaryScene::CeoOriginHome;
        store.active_agent_key = "global:ceo".into();
        let task = test_live_task("task-thinking", "思考流式渲染", ha_types::TaskStatus::Running);
        let _outcome = store.sse_store.upsert_task_snapshot(None, task);
        store.task_details.insert(
            "task-thinking".into(),
            TaskDetailView {
                task_id: "task-thinking".into(),
                title: "思考流式渲染".into(),
                status_label: "running".into(),
                live_thinking: "第一行思考内容\n第二行思考内容".into(),
                latest_headline: "执行命令 · cargo test".into(),
                live_steps: vec![
                    crate::store::LiveJournalStep {
                        id: "step-0".into(),
                        kind: "reasoning".into(),
                        icon_kind: "thinking".into(),
                        title: "第一行思考内容".into(),
                        detail: "第一行思考内容\n第二行思考内容".into(),
                        status: "ok".into(),
                        ts: "00:00".into(),
                        ask: None,
                        token_speed_label: String::new(),
                    },
                    crate::store::LiveJournalStep {
                        id: "step-1".into(),
                        kind: "tool".into(),
                        icon_kind: "terminal".into(),
                        title: "执行命令 · cargo test".into(),
                        detail: "cargo test".into(),
                        status: "running".into(),
                        ts: "00:01".into(),
                        ask: None,
                        token_speed_label: "42.5 tok/s".into(),
                    },
                ],
                ..Default::default()
            },
        );
        store.task_live_telemetry.insert(
            "task-thinking".into(),
            crate::store::TaskLiveTelemetry {
                progress_note: "请求模型推理（auto）".into(),
                started_at: "2026-12-25T07:00:00Z".into(),
                last_activity_at: "2026-12-25T07:01:00Z".into(),
                model: "gpt-5.3-codex".into(),
                step_count: 5,
                model_calls: 3,
                input_tokens: 120_000,
                output_tokens: 2_000,
                cached_input_tokens: 90_000,
                total_tokens: 122_000,
                last_request_input_tokens: 60_000,
                last_request_output_tokens: 3_000,
                last_request_cached_input_tokens: 30_000,
                last_request_latency_ms: 75_000,
                ..Default::default()
            },
        );
        let html = render_borderless_stream_chip(&store).unwrap();
        assert!(html.contains(r#"data-toggle-fold="live_stream:task-thinking""#), "{html}");
        assert!(html.contains(r#"data-task-act="stop" data-tid="task-thinking""#), "{html}");
        assert!(html.contains(r#"aria-expanded="false""#), "{html}");
        assert!(html.contains("v2-live-stream-title is-shimmer"), "{html}");
        assert!(html.contains("执行命令 · cargo test"), "{html}");
        assert!(html.contains("is-spinning"), "{html}");
        assert!(!html.contains("v2-live-thinking-body"), "collapsed live run hides thinking body: {html}");
        assert!(!html.contains("第二行思考内容"), "collapsed live run is minimal: {html}");
        assert!(!html.contains("v2-live-stream-tools-live"), "collapsed live run hides step list: {html}");
        assert!(html.contains("执行命令 · cargo test"), "{html}");
        assert!(html.contains("data-live-started-at=\"2026-12-25T07:00:00Z\""), "{html}");
        assert!(html.contains("data-live-activity-prefix=\"距上次执行 \""), "{html}");
        assert!(!html.contains("请求状态"), "{html}");
        assert!(html.contains("共 5 步"), "{html}");
        assert!(html.contains("缓存命中 50%"), "{html}");
        assert!(html.contains("速度 40.0 tok/s"), "{html}");
        assert!(html.contains("上下文 60.0K tok"), "{html}");
        assert!(html.contains("单次请求 63.0K tok"), "{html}");
        assert!(!html.contains("上下文 120.0K"), "{html}");
        assert!(html.contains("模型 gpt-5.3-codex"), "{html}");

        store
            .apply_action(UiV2Action::ToggleFold {
                fold_key: "live_stream:task-thinking".into(),
            })
            .unwrap();
        let expanded = render_borderless_stream_chip(&store).unwrap();
        assert!(expanded.contains(r#"aria-expanded="true""#), "{expanded}");
        assert!(expanded.contains("v2-live-stream-body"), "{expanded}");
        assert!(expanded.contains("v2-live-stream-tools-live"), "{expanded}");
        assert!(!expanded.contains("v2-live-stream-tools-live is-compact"), "{expanded}");
        assert!(expanded.contains("v2-live-thinking-body"), "{expanded}");
        assert!(expanded.contains("第二行思考内容"), "{expanded}");
        assert!(expanded.contains("v2-live-step-item is-running"), "{expanded}");
        assert!(expanded.contains("v2-live-step-svg is-spinning"), "{expanded}");
        assert!(expanded.contains("v2-live-step-speed tabular") && expanded.contains("42.5 tok/s"), "{expanded}");
        assert!(expanded.contains("执行命令 · cargo test"), "{expanded}");
        assert!(!expanded.contains("v2-live-step-item\" data-step-kind=\"reasoning"), "{expanded}");
    }

    #[test]
    fn live_turn_replaces_generic_model_request_headline_with_latest_tool_step() {
        let mut store = UiV2AppStore::new(1360);
        store.scene = PrimaryScene::CeoOriginHome;
        store.active_agent_key = "global:ceo".into();
        let task = test_live_task("task-tool-head", "工具步骤标题", ha_types::TaskStatus::Running);
        let _outcome = store.sse_store.upsert_task_snapshot(None, task);
        store.task_details.insert(
            "task-tool-head".into(),
            TaskDetailView {
                task_id: "task-tool-head".into(),
                title: "工具步骤标题".into(),
                status_label: "running".into(),
                latest_headline: "请求模型推理（auto）".into(),
                live_steps: vec![crate::store::LiveJournalStep {
                    id: "step-0".into(),
                    kind: "tool".into(),
                    icon_kind: "terminal".into(),
                    title: "执行命令 · git status".into(),
                    detail: "git status".into(),
                    status: "ok".into(),
                    ts: "00:01".into(),
                    ask: None,
                    token_speed_label: String::new(),
                }],
                ..Default::default()
            },
        );
        let html = render_borderless_stream_chip(&store).unwrap();
        assert!(html.contains("执行命令 · git status"), "{html}");
        assert!(!html.contains("请求模型推理（auto）"), "{html}");
        assert!(!html.contains("v2-live-stream-tools-live"), "{html}");
    }

    #[test]
    fn live_turn_streams_sse_reasoning_as_thinking_only() {
        let mut store = UiV2AppStore::new(1360);
        store.scene = PrimaryScene::CeoOriginHome;
        store.active_agent_key = "global:ceo".into();
        let task = test_live_task("task-stream", "流式思考", ha_types::TaskStatus::Running);
        let _outcome = store.sse_store.upsert_task_snapshot(None, task);
        store.task_details.insert(
            "task-stream".into(),
            TaskDetailView {
                task_id: "task-stream".into(),
                title: "流式思考".into(),
                status_label: "running".into(),
                latest_headline: "执行命令 · should-not-be-thinking".into(),
                ..Default::default()
            },
        );
        store
            .task_live_reasoning_stream
            .insert("task-stream".into(), "SSE 实时思考片段".into());
        let html = render_borderless_stream_chip(&store).unwrap();
        assert!(html.contains("SSE 实时思考片段"), "{html}");
        assert!(!html.contains("v2-live-thinking-body"), "collapsed live run shows only latest thinking line: {html}");
        assert!(!html.contains("should-not-be-thinking"), "{html}");
        store
            .apply_action(UiV2Action::ToggleFold {
                fold_key: "live_stream:task-stream".into(),
            })
            .unwrap();
        let expanded = render_borderless_stream_chip(&store).unwrap();
        assert!(expanded.contains("v2-live-thinking-body"), "{expanded}");
        assert!(expanded.contains("思考中"), "{expanded}");
        assert!(expanded.contains("SSE 实时思考片段"), "{expanded}");
    }

    #[test]
    fn live_turn_renders_ask_user_card_in_session_without_raw_tool_names() {
        let mut store = UiV2AppStore::new(1360);
        store.scene = PrimaryScene::CeoOriginHome;
        store.active_agent_key = "global:ceo".into();
        let mut task = test_live_task("task-ask-ui", "核实小说数据并定修复方向", ha_types::TaskStatus::Waiting);
        task.pending_ask = Some(ha_types::PendingAsk {
            question: "[需求规格与开工确认] 《旧时》下一步怎么走？我的建议是第一个。".into(),
            options: vec![
                ha_types::AskOption { label: "改正文：把第一章和梗概里十七年改成十四年".into() },
                ha_types::AskOption { label: "先别动，我要自己看看第一章再决定".into() },
            ],
            asked_by: None,
            multi_select: false,
        });
        let _merged = store.sse_store.upsert_task_snapshot(None, task);
        store.task_details.insert(
            "task-ask-ui".into(),
            TaskDetailView {
                task_id: "task-ask-ui".into(),
                title: "核实小说数据并定修复方向".into(),
                status_label: "waiting".into(),
                latest_headline: "等待您的确认".into(),
                live_thinking: "需要让用户决定下一步。".into(),
                live_steps: vec![
                    crate::store::LiveJournalStep {
                        id: "step-0".into(),
                        kind: "ask_user".into(),
                        icon_kind: "message".into(),
                        title: "需求规格与开工确认 · 《旧时》下一步".into(),
                        detail: "缺少必填的结构化要素：specSummary、executionPlan、acceptanceCriteria".into(),
                        status: "fail".into(),
                        ts: "07:51:08".into(),
                        ask: Some(crate::store::LiveAskUser {
                            question: "[需求规格与开工确认] 《旧时》下一步怎么走？我的建议是第一个。".into(),
                            options: vec![],
                            mode: "spec_confirm".into(),
                            answer: None,
                        }),
                        token_speed_label: String::new(),
                    },
                    crate::store::LiveJournalStep {
                        id: "step-1".into(),
                        kind: "ask_user".into(),
                        icon_kind: "message".into(),
                        title: "需求规格与开工确认 · 《旧时》下一步".into(),
                        detail: "[需求规格与开工确认] 《旧时》下一步怎么走？".into(),
                        status: "waiting".into(),
                        ts: "07:51:21".into(),
                        ask: Some(crate::store::LiveAskUser {
                            question: "[需求规格与开工确认] 《旧时》下一步怎么走？我的建议是第一个。".into(),
                            options: vec!["改正文".into(), "先别动".into()],
                            mode: "spec_confirm".into(),
                            answer: None,
                        }),
                        token_speed_label: String::new(),
                    },
                    crate::store::LiveJournalStep {
                        id: "step-2".into(),
                        kind: "tool".into(),
                        icon_kind: "terminal".into(),
                        title: "执行命令 · sqlite3 core.sqlite3".into(),
                        detail: "PRAGMA integrity_check".into(),
                        status: "ok".into(),
                        ts: "07:51:21".into(),
                        ask: None,
                        token_speed_label: String::new(),
                    },
                ],
                ..Default::default()
            },
        );
        let html = render_borderless_stream_chip(&store).unwrap();
        assert!(html.contains("v2-live-ask-wrap"), "{html}");
        assert!(html.contains(r#"data-ask-choice="先别动，我要自己看看第一章再决定""#), "{html}");
        assert!(html.contains("等待您的确认"), "{html}");
        assert!(!html.contains(">ask.user<"), "raw ask.user row must not be rendered: {html}");
        assert!(!html.contains("(ask.user)"), "raw tool id must not appear in visible label: {html}");
        store
            .apply_action(UiV2Action::ToggleFold {
                fold_key: "live_stream:task-ask-ui".into(),
            })
            .unwrap();
        let expanded = render_borderless_stream_chip(&store).unwrap();
        assert!(expanded.contains("向用户确认未通过"), "failed ask attempt renders as ask card: {expanded}");
        assert!(expanded.contains("缺少必填的结构化要素"), "{expanded}");
        assert!(expanded.contains("执行命令 · sqlite3 core.sqlite3"), "tool steps render when expanded: {expanded}");
    }

    #[test]
    fn overview_counts_only_running_or_waiting_tasks_and_skips_stopped_or_offline() {
        let mut store = UiV2AppStore::new(1360);
        store.scene = PrimaryScene::CeoOriginHome;
        store.active_agent_key = "global:ceo".into();
        store.session_subview = "orchestrator".into();
        for (tid, title, status) in [
            ("task-run", "运行中任务", ha_types::TaskStatus::Running),
            ("task-wait", "等待中任务", ha_types::TaskStatus::Running),
            ("task-stopped", "已停止任务", ha_types::TaskStatus::Stopped),
            ("task-succeeded", "已完成任务", ha_types::TaskStatus::Succeeded),
            ("task-offline", "离线任务", ha_types::TaskStatus::Running),
        ] {
            let _outcome = store
                .sse_store
                .upsert_task_snapshot(None, test_live_task(tid, title, status));
        }
        store
            .task_runtime_status
            .insert("task-run".into(), ha_types::AgentRuntimeStatus::Busy);
        store
            .task_runtime_status
            .insert("task-wait".into(), ha_types::AgentRuntimeStatus::Idle);
        store
            .task_runtime_status
            .insert("task-offline".into(), ha_types::AgentRuntimeStatus::Offline);

        let html = render_borderless_stream_chip(&store).unwrap();
        assert!(html.contains("编排总览"), "{html}");
        assert!(html.contains(r#"<span class="session-view-count">2</span>"#), "{html}");
        // Orchestrator overview only counts/rows genuinely live work; the Workers
        // pane retains closed tasks for review in its own tab.
        let orch_start = html.find(r#"data-session-pane="orchestrator""#).expect("orchestrator pane");
        let orch_end = html.find(r#"data-session-pane="workers""#).unwrap_or(html.len());
        let orch = &html[orch_start..orch_end];
        assert!(orch.contains(r#"data-drill-task="task-run""#), "{orch}");
        assert!(orch.contains(r#"data-drill-task="task-wait""#), "{orch}");
        assert!(!orch.contains(r#"data-drill-task="task-stopped""#), "{orch}");
        assert!(!orch.contains(r#"data-drill-task="task-succeeded""#), "{orch}");
        assert!(!orch.contains(r#"data-drill-task="task-offline""#), "{orch}");
    }

    #[test]
    fn registry_tree_groups_orchestrator_children_external_anchors_and_depends_on() {
        let mut store = UiV2AppStore::new(1360);
        store.scene = PrimaryScene::ProjectExplicitSession;
        store.active_project_id = "proj-nm".into();
        store.active_agent_key = "proj-nm:implicit".into();
        store.active_session_id = "main".into();
        store.session_subview = "workers".into();

        let mk = |tid: &str, title: &str, ak: &str, parent: Option<&str>, creator: &str, role: Option<&str>, deps: Vec<&str>| -> TaskSnapshot {
            serde_json::from_value(serde_json::json!({
                "taskId": tid,
                "projectId": "proj-nm",
                "parentTaskId": parent,
                "creatorId": creator,
                "agentKey": ak,
                "currentOwner": ak,
                "subagentRole": role,
                "sessionId": "main",
                "ownerEpoch": 1,
                "title": title,
                "directive": "run",
                "status": "running",
                "dependsOn": deps,
                "createdAt": "2026-12-27T00:00:00Z",
                "updatedAt": "2026-12-27T00:01:00Z"
            }))
            .unwrap()
        };

        let _outcome = store.sse_store.upsert_task_snapshot(
            None,
            mk("exp-root", "核对并补录旧卡", "proj-nm:explicit", None, "user", None, vec![]),
        );
        let _outcome = store.sse_store.upsert_task_snapshot(
            None,
            mk("imp-root", "落地生产工作区", "proj-nm:implicit", None, "proj-nm:explicit", None, vec![]),
        );
        let _outcome = store.sse_store.upsert_task_snapshot(
            None,
            mk("w-1", "修版层级实测", "proj-nm:implicit", Some("imp-root"), "proj-nm:implicit", Some("worker"), vec![]),
        );
        let _outcome = store.sse_store.upsert_task_snapshot(
            None,
            mk("w-2", "复验退改恢复", "proj-nm:implicit", Some("imp-root"), "proj-nm:implicit", Some("worker"), vec!["w-1"]),
        );
        let _outcome = store.sse_store.upsert_task_snapshot(
            None,
            mk("w-ext", "只读核对旧章节卡", "proj-nm:implicit", Some("exp-root"), "proj-nm:explicit", Some("worker"), vec![]),
        );
        store.task_live_telemetry.insert(
            "w-2".into(),
            TaskLiveTelemetry {
                last_request_input_tokens: 20_000,
                last_request_cached_input_tokens: 18_000,
                last_request_output_tokens: 240,
                last_request_latency_ms: 10_000,
                model: "deepseek-v4".into(),
                ..Default::default()
            },
        );

        let html = render_borderless_stream_chip(&store).unwrap();
        assert!(html.contains(r#"class="session-tree-list""#), "{html}");
        assert!(html.contains(r#"data-tree-root="imp-root""#), "{html}");
        assert!(html.contains(r#"data-has-children="true""#), "{html}");
        assert!(html.contains("tree-join-node"), "{html}");
        assert!(
            html.contains(r#"data-live-tile-task="imp-root""#),
            "non-interactive :implicit root must default to a compact capsule: {html}"
        );
        store
            .apply_action(UiV2Action::ToggleFold {
                fold_key: "live_tile:imp-root".into(),
            })
            .unwrap();
        let expanded_root_html = render_borderless_stream_chip(&store).unwrap();
        assert!(
            expanded_root_html.contains("tree-origin-node"),
            "expanded :implicit root card must render tree-origin-node: {expanded_root_html}"
        );
        store
            .apply_action(UiV2Action::ToggleFold {
                fold_key: "live_tile:imp-root".into(),
            })
            .unwrap();
        assert!(html.contains(r#"data-tree-root="exp-root""#), "{html}");
        assert!(html.contains("session-tree-anchor-row"), "{html}");
        assert!(html.contains(r#"class="session-tree-branch" data-tree-depth="1""#), "{html}");
        assert!(html.contains("由交互 Agent委托"), "{html}");
        assert!(html.contains("依赖: 修版层级实测"), "{html}");
        assert!(html.contains("被 1 个下游等待"), "{html}");
        assert!(html.contains("命中 90% · 24.0 tok/s"), "{html}");
        // While `imp-root` is actively outputting in the foreground, stabilized background child `w-1` stays hidden;
        // once `imp-root` settles to waiting, expanding `live_tile:w-1` shows tree lineage.
        assert!(!html.contains(r#"data-live-turn-task="w-1""#), "{html}");
        let mut imp_waiting = store.sse_store.get_task("imp-root").unwrap().clone();
        imp_waiting.status = ha_types::TaskStatus::Waiting;
        let _ = store.sse_store.upsert_task_snapshot(None, imp_waiting);
        store
            .apply_action(UiV2Action::ToggleFold {
                fold_key: "live_tile:w-1".into(),
            })
            .unwrap();
        let expanded_child_html = render_borderless_stream_chip(&store).unwrap();
        assert!(expanded_child_html.contains("is-tree-child"), "{expanded_child_html}");
        assert!(expanded_child_html.contains("└ 隶属：落地生产工作区"), "{expanded_child_html}");
        let mut imp_running = store.sse_store.get_task("imp-root").unwrap().clone();
        imp_running.status = ha_types::TaskStatus::Running;
        let _ = store.sse_store.upsert_task_snapshot(None, imp_running);

        // Focus card shows parent, sibling, upstream dependsOn, and worker's own telemetry
        store.active_worker_focus = "w-2".into();
        let focus_html = render_borderless_stream_chip(&store).unwrap();
        assert!(focus_html.contains("session-focus-relations"), "{focus_html}");
        assert!(focus_html.contains("同级并行"), "{focus_html}");
        assert!(focus_html.contains("前置依赖"), "{focus_html}");
        assert!(focus_html.contains("session-focus-telemetry"), "{focus_html}");
        assert!(focus_html.contains("缓存命中 <strong>90%</strong>"), "{focus_html}");
        assert!(focus_html.contains("速度 <strong>24.0 tok/s</strong>"), "{focus_html}");
    }

    #[test]
    fn submit_prompt_renders_immediate_spinner_breathe_and_stop_control() {
        let mut store = UiV2AppStore::new(390);
        store.scene = PrimaryScene::CeoOriginHome;
        store.active_agent_key = "global:ceo".into();
        store.live_sync_enabled = true;
        store
            .apply_action(UiV2Action::SubmitPrompt {
                text: "测试发消息动画".into(),
                mode: None,
                agent_mode: None,
            })
            .unwrap();
        let html = render_borderless_stream_chip(&store).unwrap();
        assert!(html.contains("v2-live-breathe-dot"), "{html}");
        assert!(html.contains("v2-live-step-svg is-spinning"), "{html}");
        assert!(html.contains("正在发送并等待响应…"), "{html}");
        assert!(html.contains("stop_agent"), "{html}");
    }

    #[test]
    fn live_running_task_renders_animation_even_without_details_or_steps() {
        let mut store = UiV2AppStore::new(390);
        store.scene = PrimaryScene::CeoOriginHome;
        store.active_agent_key = "global:ceo".into();
        let mut task = test_live_task("task-ttft-none", "查询最新科技新闻", ha_types::TaskStatus::Running);
        task.created_at = "2026-12-26T02:42:24.774Z".into();
        task.updated_at = "2026-12-26T02:42:24.774Z".into();
        let _outcome = store.sse_store.upsert_task_snapshot(None, task);

        let html_no_detail = render_borderless_stream_chip(&store).unwrap();
        assert!(html_no_detail.contains(r#"data-live-turn-task="task-ttft-none""#), "{html_no_detail}");
        assert!(html_no_detail.contains("v2-live-breathe-dot"), "{html_no_detail}");
        assert!(html_no_detail.contains("v2-live-step-svg is-spinning"), "{html_no_detail}");
        assert!(html_no_detail.contains("v2-live-stream-title is-shimmer"), "{html_no_detail}");
        assert!(html_no_detail.contains("正在请求模型推理…"), "{html_no_detail}");
        assert!(html_no_detail.contains(r#"data-live-started-at="2026-12-26T02:42:24.774Z""#), "{html_no_detail}");
        assert!(html_no_detail.contains(r#"data-task-act="stop" data-tid="task-ttft-none""#), "{html_no_detail}");

        store.task_details.insert(
            "task-ttft-none".into(),
            crate::store::TaskDetailView {
                task_id: "task-ttft-none".into(),
                ..Default::default()
            },
        );
        let html_empty_detail = render_borderless_stream_chip(&store).unwrap();
        assert!(html_empty_detail.contains(r#"data-live-turn-task="task-ttft-none""#), "{html_empty_detail}");
        assert!(html_empty_detail.contains("v2-live-step-svg is-spinning"), "{html_empty_detail}");
        assert!(html_empty_detail.contains("正在请求模型推理…"), "{html_empty_detail}");
        assert!(html_empty_detail.contains(r#"data-live-started-at="2026-12-26T02:42:24.774Z""#), "{html_empty_detail}");
    }

    #[test]
    fn session_view_toolbar_stays_visible_for_board_tab_even_when_idle() {
        let mut store = UiV2AppStore::new(390);
        crate::live_sync::clear_demo_seeds_for_live_mode(&mut store);
        store.scene = PrimaryScene::CeoOriginHome;
        store.active_agent_key = "global:ceo".into();
        store.session_subview = "interactive".into();

        let idle_html = render_borderless_stream_chip(&store).unwrap();
        assert!(idle_html.contains(r#"class="session-view-toolbar""#));
        assert!(idle_html.contains(r#"class="session-view-tabs""#));
        assert!(idle_html.contains(r#"data-session-subview="board""#));
        assert!(!idle_html.contains("is-idle-collapsed"));

        let _outcome = store
            .sse_store
            .upsert_task_snapshot(None, test_live_task("task-live", "执行中", ha_types::TaskStatus::Running));
        let busy_html = render_borderless_stream_chip(&store).unwrap();
        assert!(busy_html.contains(r#"class="session-view-toolbar""#));
        assert!(!busy_html.contains("is-idle-collapsed"));
    }

    #[test]
    fn inline_chat_history_fold_expands_and_collapses_without_leaving_session() {
        let mut store = UiV2AppStore::new(1280);
        crate::live_sync::clear_demo_seeds_for_live_mode(&mut store);
        store.active_project_id = "proj-hist".into();
        store.active_agent_key = "proj-hist:explicit".into();
        store.scene = PrimaryScene::ProjectExplicitSession;

        let mut done_task =
            test_live_task("task-hist-done", "已完成的构建任务", ha_types::TaskStatus::Succeeded);
        done_task.project_id = Some("proj-hist".into());
        done_task.agent_key = Some("proj-hist:explicit".into());
        done_task.session_id = Some("main".into());
        let _outcome = store.sse_store.upsert_task_snapshot(None, done_task);

        let closed_html = render_borderless_stream_chip(&store).unwrap();
        let closed_interactive = closed_html.split(r#"data-session-pane="orchestrator""#).next().unwrap();
        assert!(closed_interactive.contains(r#"data-toggle-fold="chat_history:proj-hist:explicit""#), "{closed_interactive}");
        assert!(closed_interactive.contains(r#"aria-expanded="false""#), "{closed_interactive}");
        assert!(closed_interactive.contains("展开"), "{closed_interactive}");
        assert!(!closed_interactive.contains("已完成的构建任务"), "collapsed inline history must stay hidden in interactive stream");
        assert_eq!(closed_html.matches(r#"data-goto-panel="history""#).count(), 1);
        assert!(closed_html.contains("查看任务历史"));

        store
            .apply_action(UiV2Action::ToggleFold {
                fold_key: "chat_history:proj-hist:explicit".into(),
            })
            .unwrap();
        assert_eq!(store.scene, PrimaryScene::ProjectExplicitSession);
        let open_html = render_borderless_stream_chip(&store).unwrap();
        let open_interactive = open_html.split(r#"data-session-pane="orchestrator""#).next().unwrap();
        assert!(open_interactive.contains(r#"v2-chat-history-body"#), "{open_interactive}");
        assert!(open_interactive.contains("已完成的构建任务"), "{open_interactive}");
        assert!(open_interactive.contains("收起历史任务 ▴"), "{open_interactive}");
        assert!(open_interactive.contains("收起"), "{open_interactive}");

        store
            .apply_action(UiV2Action::ToggleFold {
                fold_key: "chat_history:proj-hist:explicit".into(),
            })
            .unwrap();
        let reclosed_html = render_borderless_stream_chip(&store).unwrap();
        let reclosed_interactive = reclosed_html.split(r#"data-session-pane="orchestrator""#).next().unwrap();
        assert!(!reclosed_interactive.contains("v2-chat-history-body"), "{reclosed_interactive}");
        assert!(!reclosed_interactive.contains("已完成的构建任务"), "{reclosed_interactive}");
    }

    #[test]
    fn live_inline_stream_head_renders_explicit_expand_and_collapse_labels() {
        let mut store = UiV2AppStore::new(1280);
        crate::live_sync::clear_demo_seeds_for_live_mode(&mut store);
        store.scene = PrimaryScene::CeoOriginHome;
        store.active_agent_key = "global:ceo".into();
        let task = test_live_task("task-live-chev", "执行检查", ha_types::TaskStatus::Running);
        let _outcome = store.sse_store.upsert_task_snapshot(None, task);

        let closed_html = render_borderless_stream_chip(&store).unwrap();
        assert!(closed_html.contains(r#"data-toggle-fold="live_stream:task-live-chev" aria-expanded="false""#), "{closed_html}");
        assert!(closed_html.contains(r#"<span class="v2-fold-badge-lbl">展开</span><span class="v2-fold-badge-arrow">▸</span>"#), "{closed_html}");

        store
            .apply_action(UiV2Action::ToggleFold {
                fold_key: "live_stream:task-live-chev".into(),
            })
            .unwrap();
        let open_html = render_borderless_stream_chip(&store).unwrap();
        assert!(open_html.contains(r#"data-toggle-fold="live_stream:task-live-chev" aria-expanded="true""#), "{open_html}");
        assert!(open_html.contains(r#"<span class="v2-fold-badge-lbl">收起</span><span class="v2-fold-badge-arrow">▾</span>"#), "{open_html}");

        store
            .apply_action(UiV2Action::ToggleFold {
                fold_key: "live_stream:task-live-chev".into(),
            })
            .unwrap();
        let reclosed_html = render_borderless_stream_chip(&store).unwrap();
        assert!(reclosed_html.contains(r#"data-toggle-fold="live_stream:task-live-chev" aria-expanded="false""#), "{reclosed_html}");
        assert!(reclosed_html.contains(r#"<span class="v2-fold-badge-lbl">展开</span><span class="v2-fold-badge-arrow">▸</span>"#), "{reclosed_html}");
    }

    #[test]
    fn non_ingress_session_shows_revive_banner_and_confirm_modal_flow() {
        let mut store = UiV2AppStore::new(1280);
        crate::live_sync::clear_demo_seeds_for_live_mode(&mut store);
        store.live_sync_enabled = true;
        store.scene = PrimaryScene::ProjectExplicitSession;
        store.active_project_id = "proj-ing".into();
        store.active_agent_key = "proj-ing:explicit".into();
        store.active_session_id = "main".into();
        store.sessions_by_agent.insert(
            "proj-ing:explicit".into(),
            vec![
                crate::store::ChatSessionSummary {
                    session_id: "main".into(),
                    title: "旧主会话".into(),
                    is_main: true,
                    is_sub_session: false,
                    has_live_task: false,
                    accepts_external_ingress: false,
                    last_message_preview: String::new(),
                    updated_at: "2026-12-26T00:00:00Z".into(),
                    archived: false,
                },
                crate::store::ChatSessionSummary {
                    session_id: "sess-new".into(),
                    title: "新活跃会话".into(),
                    is_main: false,
                    is_sub_session: false,
                    has_live_task: true,
                    accepts_external_ingress: true,
                    last_message_preview: String::new(),
                    updated_at: "2026-12-26T01:00:00Z".into(),
                    archived: false,
                },
            ],
        );

        let stream_html = render_borderless_stream_chip(&store).unwrap();
        assert!(stream_html.contains("外部接收"), "{stream_html}");
        assert!(stream_html.contains("历史会话（只读）"), "{stream_html}");
        assert!(stream_html.contains("新活跃会话"), "{stream_html}");
        assert!(stream_html.contains(r#"data-revive-chat-session="main""#), "{stream_html}");

        store.pending_ingress_transfer = Some(crate::store::PendingIngressTransfer {
            agent_key: "proj-ing:explicit".into(),
            target_session_id: "main".into(),
            target_title: "旧主会话".into(),
            current_ingress_session_id: "sess-new".into(),
            current_ingress_title: "新活跃会话".into(),
            pending_prompt: Some("继续旧任务".into()),
        });
        let shell_html = crate::chips::render_app_shell_chip(&store).unwrap();
        assert!(shell_html.contains(r#"id="ha-ingress-transfer-modal""#), "{shell_html}");
        assert!(shell_html.contains(r#"data-ui-act="confirm-ingress-transfer""#), "{shell_html}");
        assert!(shell_html.contains(r#"data-ui-act="cancel-ingress-transfer""#), "{shell_html}");

        store.pending_http_effects.clear();
        let _patches = store
            .apply_action(UiV2Action::ConfirmIngressTransfer)
            .unwrap();
        assert!(store.pending_ingress_transfer.is_none());
        assert_eq!(store.pending_http_effects.len(), 1);
        assert_eq!(store.pending_http_effects[0].tag, "chat_send");
        assert!(store.pending_http_effects[0]
            .request
            .body_json
            .as_deref()
            .unwrap_or("")
            .contains("\"confirmTransferIngress\":true"));

        store.pending_ingress_transfer = Some(crate::store::PendingIngressTransfer {
            agent_key: "proj-ing:explicit".into(),
            target_session_id: "main".into(),
            target_title: "旧主会话".into(),
            current_ingress_session_id: "sess-new".into(),
            current_ingress_title: "新活跃会话".into(),
            pending_prompt: None,
        });
        let _patches = store
            .apply_action(UiV2Action::CancelIngressTransfer)
            .unwrap();
        assert!(store.pending_ingress_transfer.is_none());
    }

    #[test]
    fn tech_master_session_and_mode_display_tech_master_labels_not_interactive() {
        let mut store = UiV2AppStore::new(1280);
        store.scene = PrimaryScene::ProjectExplicitSession;
        store.active_project_id = "humanagent".into();
        store.active_agent_key = "humanagent:tech_master".into();
        store.tech_master_mode_agents.clear();
        let shell_tm = crate::chips::render_app_shell_chip(&store).unwrap();
        assert!(shell_tm.contains("技术大师"), "{shell_tm}");
        let stream_tm = render_borderless_stream_chip(&store).unwrap();
        assert!(
            stream_tm.contains("TechMaster · 升级官"),
            "subview tab must show TechMaster · 升级官 for :tech_master: {stream_tm}"
        );

        store.active_agent_key = "humanagent:explicit".into();
        store
            .tech_master_mode_agents
            .insert("humanagent:explicit".into());
        let shell_mode = crate::chips::render_app_shell_chip(&store).unwrap();
        assert!(shell_mode.contains("· 技术大师"), "{shell_mode}");
        let stream_mode = render_borderless_stream_chip(&store).unwrap();
        assert!(
            stream_mode.contains(r#"data-session-subview="interactive""#)
                && stream_mode.contains("<span>技术大师</span>"),
            "subview tab must show 技术大师 when active_tech_master_mode is on: {stream_mode}"
        );
    }

    #[test]
    fn plan_checklist_renders_hard_edged_square_checkboxes_without_dots_in_live_and_drill() {
        let steps = vec![
            ("done".to_string(), "Step one".to_string()),
            ("in_progress".to_string(), "Step two".to_string()),
            ("pending".to_string(), "Step three".to_string()),
            ("failed".to_string(), "Step four".to_string()),
            ("skipped".to_string(), "Step five".to_string()),
        ];
        let list_html = render_plan_checklist_items_html(&steps);
        assert!(!list_html.contains(r#"class="dot "#), "plan checklist must not use circular dots: {list_html}");
        assert!(!list_html.contains("status-dot"), "plan checklist must not use status-dot: {list_html}");
        for expected in [
            r#"v2-live-plan-check is-done"#,
            r#"v2-live-plan-check is-active"#,
            r#"v2-live-plan-check is-pending"#,
            r#"v2-live-plan-check is-fail"#,
            r#"v2-live-plan-check is-muted"#,
            r#"<span class="v2-live-plan-idx tabular">01</span>"#,
            r#"<span class="v2-live-plan-idx tabular">05</span>"#,
            r#"stroke-dasharray="2.5 2""#,
        ] {
            assert!(list_html.contains(expected), "missing `{expected}` in {list_html}");
        }

        let mut store = UiV2AppStore::new(1280);
        store.scene = PrimaryScene::ImplicitReadonlyDrill;
        store.active_drill_task_id = Some("task-drill-plan".into());
        store.task_details.insert(
            "task-drill-plan".into(),
            crate::store::TaskDetailView {
                task_id: "task-drill-plan".into(),
                plan_steps: steps,
                ..crate::store::TaskDetailView::default()
            },
        );
        let drill_html = render_borderless_stream_chip(&store).unwrap();
        assert!(drill_html.contains(r#"class="v2-live-plan-card is-drill""#), "{drill_html}");
        let start = drill_html.find(r#"class="v2-live-plan-card is-drill""#).unwrap();
        let section_end = drill_html[start..].find("</section>").unwrap() + start;
        let plan_section = &drill_html[start..section_end];
        assert!(!plan_section.contains(r#"class="dot "#), "drill plan must not use circular dots: {plan_section}");
        assert!(!plan_section.contains("status-dot"), "drill plan must not use status-dot: {plan_section}");
        assert!(drill_html.contains(r#"class="v2-live-plan-kicker">PLAN</span>"#) || plan_section.contains(r#"class="v2-live-plan-kicker">PLAN</span>"#));
        assert!(plan_section.contains(r#"class="v2-live-plan-bar-fill""#), "{plan_section}");
    }

    #[test]
    fn live_plan_card_filters_removed_steps_from_detail_fallback() {
        let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-plan-filter",
            "title": "Plan filter",
            "directive": "check",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-27T00:00:00Z",
            "updatedAt": "2026-12-27T00:01:00Z"
        }))
        .unwrap();
        snap.plan_steps.clear();
        let detail = crate::store::TaskDetailView {
            task_id: "task-plan-filter".into(),
            plan_steps: vec![
                ("removed".into(), "旧步骤".into()),
                ("done".into(), "步骤一".into()),
                ("in_progress".into(), "步骤二".into()),
            ],
            ..crate::store::TaskDetailView::default()
        };
        let html = render_live_plan_card_html(&snap, Some(&detail), &crate::ops::FoldSet::default());
        assert!(html.contains("1/2"), "removed step must not count in progress total: {html}");
        assert!(!html.contains("旧步骤"), "{html}");
        assert!(html.contains("步骤一") && html.contains("步骤二"), "{html}");
    }

    #[test]
    fn terminal_task_plan_card_auto_closes_and_defaults_collapsed() {
        let ok_snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-plan-terminal-ok",
            "title": "Done task",
            "directive": "test",
            "ownerEpoch": 1,
            "status": "succeeded",
            "stage": "closed",
            "createdAt": "2026-12-27T00:00:00Z",
            "updatedAt": "2026-12-27T00:01:00Z",
            "checkpoint": {
                "checkpointId": "ckpt-1",
                "outcome": "succeeded",
                "summary": "已完成全部验证并收口",
                "turnCount": 1
            },
            "planSteps": [
                { "id": "1", "title": "核对现状", "status": "done" },
                { "id": "2", "title": "修复缺陷", "status": "in_progress" },
                { "id": "3", "title": "验收结案", "status": "pending" }
            ]
        }))
        .unwrap();
        let html = render_live_plan_card_html(&ok_snap, None, &crate::ops::FoldSet::default());
        assert!(html.contains("3/3"), "terminal succeeded task must close open steps: {html}");
        assert!(html.contains("is-complete"), "{html}");
        assert!(html.contains(r#"aria-expanded="false""#), "terminal plan card must default collapsed: {html}");
        assert!(html.contains("执行计划 · 已完成"), "{html}");

        let fail_snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-plan-terminal-fail",
            "title": "Failed task",
            "directive": "test",
            "ownerEpoch": 1,
            "status": "failed",
            "createdAt": "2026-12-27T00:00:00Z",
            "updatedAt": "2026-12-27T00:01:00Z",
            "planSteps": [
                { "id": "1", "title": "步骤一", "status": "done" },
                { "id": "2", "title": "步骤二", "status": "in_progress" }
            ]
        }))
        .unwrap();
        let mut folds = crate::ops::FoldSet::default();
        folds.toggle("live_plan:task-plan-terminal-fail");
        let fail_html = render_live_plan_card_html(&fail_snap, None, &folds);
        assert!(fail_html.contains("执行计划 · 已结束"), "{fail_html}");
        assert!(fail_html.contains("1/2"), "{fail_html}");
        assert!(fail_html.contains("已跳过") && !fail_html.contains("进行中"), "{fail_html}");
    }

    #[test]
    fn terminal_inline_turn_hides_stop_button_and_falls_back_to_checkpoint_summary() {
        let snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-inline-terminal",
            "title": "Finished AGY task",
            "directive": "test",
            "ownerEpoch": 1,
            "status": "succeeded",
            "stage": "closed",
            "createdAt": "2026-12-27T00:00:00Z",
            "updatedAt": "2026-12-27T00:01:00Z",
            "checkpoint": {
                "checkpointId": "ckpt-term",
                "outcome": "succeeded",
                "summary": "AGY 最终结案总结：所有核验通过。",
                "turnCount": 1
            }
        }))
        .unwrap();
        let mut store = UiV2AppStore::new(1280);
        crate::live_sync::clear_demo_seeds_for_live_mode(&mut store);
        store.live_sync_enabled = true;
        store.scene = PrimaryScene::ProjectExplicitSession;
        store.active_project_id = "proj-term".into();
        store.active_agent_key = "proj-term:explicit".into();
        store.active_session_id = "main".into();
        let _outcome = store.sse_store.upsert_task_snapshot(None, snap.clone());
        store.folds.toggle("live_stream:task-inline-terminal");
        let vm = project_stream_vm(&store).expect("project stream vm");
        let html = render_live_inline_turn_html(&vm, &snap, 0, None, true, false, false);
        assert!(!html.contains(r#"data-task-act="stop""#), "terminal card must hide stop button: {html}");
        assert!(html.contains("AGY 最终结案总结：所有核验通过。"), "terminal card must fall back to checkpoint summary: {html}");
    }

    #[test]
    fn shared_session_mode_tabs_render_for_any_workspace_and_ceo_without_changing_session() {
        let mut store = UiV2AppStore::new(1280);
        // 1. Non-self-source project (e.g. ntework / routecodex)
        store.projects.iter_mut().for_each(|p| p.is_self_source = false);
        store.scene = PrimaryScene::ProjectExplicitSession;
        store.active_project_id = "ntework".into();
        store.active_agent_key = "ntework:explicit".into();
        store.active_session_id = "main".into();
        store.tech_master_mode_agents.clear();

        let off_html = render_borderless_stream_chip(&store).unwrap();
        assert!(off_html.contains(r#"data-set-agent-mode="normal""#), "{off_html}");
        assert!(off_html.contains(r#"data-set-agent-mode="tech_master""#), "{off_html}");
        assert!(off_html.contains("交互 Agent") && off_html.contains("技术大师"), "{off_html}");

        store
            .apply_action(crate::store::UiV2Action::SetTechMasterMode { enabled: true })
            .unwrap();
        assert_eq!(store.active_agent_key, "ntework:explicit");
        assert_eq!(store.active_session_id, "main");
        assert_eq!(
            store.resolve_active_provider_scope(),
            crate::store::UiV2ProviderScope::ProjectTechMaster
        );
        let on_html = render_borderless_stream_chip(&store).unwrap();
        assert!(on_html.contains(r#"role-tab is-active" data-set-agent-mode="tech_master""#), "{on_html}");
        assert!(on_html.contains("技术大师 · "), "{on_html}");
        let composer_html = crate::chips::composer_inject_chip::render_composer_dock_chip(&store).unwrap();
        assert!(composer_html.contains("技术大师"), "{composer_html}");

        // 2. CEO origin home also renders unified mode toggle tabs in the same session.
        store.scene = PrimaryScene::CeoOriginHome;
        store.active_project_id.clear();
        store.active_agent_key = "global:ceo".into();
        store.active_session_id = "main".into();
        let ceo_html = render_borderless_stream_chip(&store).unwrap();
        assert!(ceo_html.contains(r#"data-set-agent-mode="normal""#), "{ceo_html}");
        assert!(ceo_html.contains(r#"data-set-agent-mode="tech_master""#), "{ceo_html}");
        assert!(ceo_html.contains("CEO") && ceo_html.contains("技术大师"), "{ceo_html}");
    }
}
