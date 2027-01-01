//! Tier-2 Composite Surface Chip `C4 ComposerInjectChip` (`O12 UiCircuit2 + MC01 + MC04 + MC09 + MC11`).
//!
//! Renders the bottom Slash popup, attached image strip, opt-in MCP pills bar (`MC11`),
//! targeted task ask/instruct pill, FIFO queued prompts Steer bar, input pill bar,
//! 3-button origin dock, and multimodal + opt-in MCP + Provider/Model inject drawer.

// @chip:circuit-pure

use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::{
    render_bento_grid, render_chip_btn, render_dot_label, render_effort_pills_html,
    render_effort_pills_html_for_op, render_mcp_picker_chip, render_planar_group_box,
    render_provider_model_picker_with_pool, render_sec_label, render_sec_label_spaced,
    render_selected_mcp_pills_bar, resolve_v2_effort_display, resolve_v2_model_effort_profile,
    BentoTileSpec, ChipBtn, PlanarGroupRow,
};
use crate::ops::{
    escape_html, is_remote_ui_only_client, is_storage_bridge_client, ui_l0_dom_projection,
    ui_l0_view_guard, PrimaryScene, UiL0DomProjection, UiL0ViewGuard, UiV2ChipPolicyTable,
    UI_V2_CHIP_POLICY_TABLE,
};
use crate::store::{QueuedPromptEntry, SlashSkillRow, TargetTaskRef, UiV2AppStore};
use pipeline_runtime::operators::mux;
use pipeline_runtime::ontology::{CompositeChip, Effect};

#[derive(Debug, Clone, Copy)]
struct V2BusySecondaryRule {
    is_queue_mode: bool,
    act: &'static str,
    label: &'static str,
    title: &'static str,
    send_title: &'static str,
}

// @table:decisions object=UiV2BusyInputSecondary kind=composer_alt_action module=composer_inject_chip
const V2_BUSY_SECONDARY_ACTION_TABLE: &[V2BusySecondaryRule] = &[
    V2BusySecondaryRule {
        is_queue_mode: false,
        act: "submit-prompt-queue",
        label: "排队 Q",
        title: "当前默认 Steer 转向；点击改为排队 (Queue)",
        send_title: "发送（默认转向 Steer）",
    },
    V2BusySecondaryRule {
        is_queue_mode: true,
        act: "submit-prompt-steer",
        label: "Steer",
        title: "当前默认排队；点击改为立即转向 (Steer)",
        send_title: "发送（默认排队 Q）",
    },
];

fn lookup_v2_busy_secondary_action(busy_input_mode: &str) -> &'static V2BusySecondaryRule {
    let is_queue_mode = busy_input_mode == "queue";
    appsdk_table_engine::find_rule(V2_BUSY_SECONDARY_ACTION_TABLE, |r| {
        r.is_queue_mode == is_queue_mode
    })
    .ok()
    .flatten()
    .unwrap_or(&V2_BUSY_SECONDARY_ACTION_TABLE[0])
}

#[derive(Debug, Clone, Copy)]
pub struct V2SubmitModeResolutionRule {
    pub explicit_mode: Option<&'static str>,
    pub explicit_is_other: bool,
    pub default_is_queue: Option<bool>,
    pub effective_mode: &'static str,
}

// @table:decisions object=UiV2SubmitMode kind=submit_mode_resolution module=composer_inject_chip
pub const V2_SUBMIT_MODE_RESOLUTION_TABLE: &[V2SubmitModeResolutionRule] = &[
    V2SubmitModeResolutionRule {
        explicit_mode: Some("steer"),
        explicit_is_other: false,
        default_is_queue: None,
        effective_mode: "steer",
    },
    V2SubmitModeResolutionRule {
        explicit_mode: Some("queue"),
        explicit_is_other: false,
        default_is_queue: None,
        effective_mode: "queue",
    },
    V2SubmitModeResolutionRule {
        explicit_mode: None,
        explicit_is_other: true,
        default_is_queue: Some(true),
        effective_mode: "queue",
    },
    V2SubmitModeResolutionRule {
        explicit_mode: None,
        explicit_is_other: true,
        default_is_queue: Some(false),
        effective_mode: "steer",
    },
];

pub fn resolve_v2_submit_mode(explicit_mode: Option<&str>, default_busy_mode: &str) -> &'static str {
    let is_explicit_steer = explicit_mode == Some("steer");
    let is_explicit_queue = explicit_mode == Some("queue");
    let is_other = !is_explicit_steer && !is_explicit_queue;
    let default_is_queue = default_busy_mode == "queue";
    appsdk_table_engine::find_rule(V2_SUBMIT_MODE_RESOLUTION_TABLE, |r| {
        let match_explicit = mux::mux2(
            r.explicit_mode == Some("steer"),
            is_explicit_steer,
            mux::mux2(
                r.explicit_mode == Some("queue"),
                is_explicit_queue,
                r.explicit_is_other && is_other,
            ),
        );
        match_explicit && r.default_is_queue.is_none_or(|v| v == default_is_queue)
    })
    .ok()
    .flatten()
    .map(|r| r.effective_mode)
    .unwrap_or("steer")
}

pub struct ComposerDockViewModel<'a> {
    pub scene: PrimaryScene,
    pub active_agent_key: &'a str,
    pub session_has_live_task: bool,
    pub active_session_label: String,
    pub drill_owner_session: Option<&'a str>,
    pub drill_owner_label: Option<String>,
    pub draft: &'a str,
    pub slash_menu_open: bool,
    pub skill_menu_open: bool,
    pub pending_image_count: usize,
    pub is_ceo_agent: bool,
    pub is_multi_session_agent: bool,
    pub queued_prompts: &'a [String],
    pub queued_items: &'a [QueuedPromptEntry],
    pub selected_mcp_servers: &'a [String],
    pub slash_skills: &'a [SlashSkillRow],
    pub target_ref: Option<&'a TargetTaskRef>,
    pub context_pct: u64,
    pub token_speed_label: Option<String>,
    pub busy_input_mode: &'a str,
    pub active_provider: &'a str,
    pub active_model: &'a str,
    pub active_effort: &'a str,
    pub effective_effort: &'a str,
    pub worker_effort: &'a str,
    pub effective_worker_effort: &'a str,
    pub active_protocol: &'a str,
    pub turbo_enabled: bool,
    pub allowed_paths_count: usize,
    pub composer_more_open: bool,
    pub composer_plus_open: bool,
    pub composer_effort_open: bool,
    pub composer_mode_open: bool,
    pub new_session_dialog_open: bool,
    pub is_self_source_project: bool,
    pub self_source_project_id: String,
    pub is_android_bridge: bool,
    pub is_remote_ui_only: bool,
    pub active_tech_master_mode: bool,
    pub can_toggle_tech_master_mode: bool,
}

fn project_composer_vm(store: &UiV2AppStore) -> Result<ComposerDockViewModel<'_>, String> {
    let active_session_label = mux::mux2_lazy(
        store.is_tech_master_mode_active(),
        store,
        |store| {
            let is_ceo = store.active_agent_key == store.ceo_agent_key
                || store.active_agent_key.eq_ignore_ascii_case("global:ceo");
            mux::mux2_lazy(
                is_ceo,
                store,
                |_| "CEO · 技术大师".to_string(),
                |store| {
                    let proj = store.project_display_name(
                        (!store.active_project_id.is_empty())
                            .then_some(store.active_project_id.as_str()),
                        Some(store.active_agent_key.as_str()),
                    );
                    format!("{proj} · 技术大师")
                },
            )
        },
        |store| store.session_display_label(&store.active_agent_key),
    );
    let drill_owner_session = mux::mux2_lazy(
        store.scene == PrimaryScene::ImplicitReadonlyDrill,
        store,
        |store| {
            store
                .active_drill_task_id
                .as_deref()
                .and_then(|tid| {
                    store
                        .task_details
                        .get(tid)
                        .and_then(|d| d.agent_key.as_deref())
                        .or_else(|| {
                            store
                                .sse_store
                                .get_task(tid)
                                .and_then(|t| t.agent_key.as_deref())
                        })
                })
                .filter(|s| !s.is_empty())
        },
        |_| None,
    );
    let drill_owner_label = drill_owner_session.map(|ak| store.session_display_label(ak));
    let (_, _, context_pct) = store.resolve_active_context_usage();
    let ak = store.active_agent_key.as_str();
    let session_has_live_task =
        store.session_has_live_execution(ak, &store.active_session_id);
    let token_speed_label = mux::mux2_lazy(
        store.scene == PrimaryScene::ImplicitReadonlyDrill,
        (),
        |_| {
            store
                .active_drill_task_id
                .as_deref()
                .and_then(|tid| store.task_live_telemetry.get(tid))
                .and_then(|t| t.token_speed_tps())
                .map(crate::store::format_token_speed_label)
                .filter(|s| !s.is_empty())
        },
        |_| {
            mux::mux2_lazy(
                store.session_subview == "workers" && !store.active_worker_focus.is_empty(),
                (),
                |_| {
                    store
                        .task_live_telemetry
                        .get(store.active_worker_focus.as_str())
                        .and_then(|t| t.token_speed_tps())
                        .map(crate::store::format_token_speed_label)
                        .filter(|s| !s.is_empty())
                },
                |_| {
                    let pid = store.active_project_id.as_str();
                    let ak_str = store.active_agent_key.as_str();
                    let sid = store.active_session_id.as_str();
                    let is_ceo = store.is_ceo_agent_key(ak_str);
                    let live_in_session: Vec<&ha_types::TaskSnapshot> = store
                        .sse_store
                        .tasks()
                        .values()
                        .filter(|t| {
                            t.status.is_live()
                                && !t.archived
                                && mux::mux2(
                                    is_ceo,
                                    t.agent_key.as_deref() == Some(ak_str)
                                        || t.current_owner.as_deref() == Some(ak_str),
                                    store.task_belongs_to_session(t, ak_str, pid, sid),
                                )
                        })
                        .collect();
                    let live_worker_count = live_in_session
                        .iter()
                        .filter(|t| t.parent_task_id.is_some() || t.subagent_role.is_some())
                        .count();
                    let primary_root = live_in_session
                        .iter()
                        .copied()
                        .filter(|t| {
                            t.parent_task_id.is_none()
                                && t.subagent_role.is_none()
                                && (t.agent_key.as_deref() == Some(ak_str)
                                    || t.current_owner.as_deref() == Some(ak_str))
                        })
                        .max_by(|a, b| a.updated_at.cmp(&b.updated_at));
                    let root_tps = |root: &ha_types::TaskSnapshot| {
                        store
                            .task_live_telemetry
                            .get(&root.task_id)
                            .and_then(|t| t.token_speed_tps())
                    };
                    let resolved_tps = mux::mux2_lazy(
                        live_worker_count > 1,
                        (),
                        |_| {
                            primary_root
                                .filter(|r| store.is_task_actually_working(r))
                                .and_then(root_tps)
                        },
                        |_| {
                            mux::mux_opt_lazy(
                                primary_root.and_then(root_tps),
                                Some,
                                || {
                                    let mut single: Vec<f64> = live_in_session
                                        .iter()
                                        .filter_map(|t| {
                                            store
                                                .task_live_telemetry
                                                .get(&t.task_id)
                                                .and_then(|tele| tele.token_speed_tps())
                                        })
                                        .collect();
                                    mux::mux2_lazy(
                                        single.len() == 1,
                                        (),
                                        |_| single.pop(),
                                        |_| None,
                                    )
                                },
                            )
                        },
                    );
                    resolved_tps
                        .map(crate::store::format_token_speed_label)
                        .filter(|s| !s.is_empty())
                },
            )
        },
    );
    let (is_self_source_project, self_source_project_id) = store
        .projects
        .iter()
        .find(|p| p.id == store.active_project_id)
        .map(|p| (p.is_self_source, p.id.clone()))
        .unwrap_or((false, String::new()));
    Ok(ComposerDockViewModel {
        scene: store.scene,
        active_agent_key: ak,
        session_has_live_task,
        active_session_label,
        drill_owner_session,
        drill_owner_label,
        draft: &store.composer_draft,
        slash_menu_open: store.slash_menu_open,
        skill_menu_open: store.skill_menu_open,
        pending_image_count: store.pending_images.len(),
        is_ceo_agent: store.is_ceo_agent_key(&store.active_agent_key),
        is_multi_session_agent: store.is_multi_session_agent_key(&store.active_agent_key),
        queued_prompts: &store.queued_prompts,
        queued_items: &store.queued_prompt_items,
        selected_mcp_servers: &store.selected_mcp_servers,
        slash_skills: &store.slash_skills,
        target_ref: store.target_task_ref.as_ref(),
        context_pct,
        token_speed_label,
        busy_input_mode: &store.busy_input_mode,
        active_provider: &store.provider_model.active_provider,
        active_model: &store.provider_model.active_model,
        active_effort: &store.provider_model.active_effort,
        effective_effort: &store.provider_model.effective_effort,
        worker_effort: &store.provider_model.worker_effort,
        effective_worker_effort: &store.provider_model.effective_worker_effort,
        active_protocol: &store.provider_model.active_protocol,
        turbo_enabled: store.provider_model.turbo_enabled,
        allowed_paths_count: store.allowed_paths.len(),
        composer_more_open: store.folds.is_open("composer_more"),
        composer_plus_open: store.composer_plus_open,
        composer_effort_open: store.composer_effort_open,
        composer_mode_open: store.composer_mode_open,
        new_session_dialog_open: store.new_session_dialog_open,
        is_self_source_project,
        self_source_project_id,
        is_android_bridge: is_storage_bridge_client(&store.bootstrap),
        is_remote_ui_only: is_remote_ui_only_client(&store.bootstrap),
        active_tech_master_mode: store.is_tech_master_mode_active(),
        can_toggle_tech_master_mode: ak == store.ceo_agent_key
            || ak.eq_ignore_ascii_case("global:ceo")
            || ak.ends_with(":explicit")
            || ak.ends_with(":tech_master"),
    })
}

fn drill_jump_btn(ak: Option<&str>, lbl: Option<&str>) -> String {
    mux::mux_opt_lazy(
        ak,
        |ak| {
            mux::mux_opt_lazy(
                lbl,
                |lbl| {
                    render_chip_btn(&ChipBtn::attr(
                        &format!("去 {lbl} 继续对话 ↗"),
                        "data-select-session",
                        ak,
                        true,
                    ))
                },
                || {
                    render_chip_btn(&ChipBtn::attr(
                        "去所属会话继续对话 ↗",
                        "data-select-session",
                        ak,
                        true,
                    ))
                },
            )
        },
        || {
            render_chip_btn(&ChipBtn::attr(
                "← 返回会话",
                "data-ui-act",
                "exit-drill",
                true,
            ))
        },
    )
}

fn emit_composer_drill_lock(vm: &ComposerDockViewModel<'_>) -> String {
    let jump_btn = drill_jump_btn(vm.drill_owner_session, vm.drill_owner_label.as_deref());
    format!(
        r#"<div class="readonly-composer-lock" style="display:flex;align-items:center;justify-content:space-between;gap:10px;padding:10px 14px;border-radius:16px;background:var(--surface);color:var(--text);font-size:12.5px;"><span>正在查看任务详情</span>{jump_btn}</div>"#
    )
}

fn render_context_ring(pct: u64) -> String {
    let pct = pct.min(100);
    let radius = 9.0_f64;
    let circumference = 2.0 * std::f64::consts::PI * radius;
    let offset = circumference * (1.0 - pct as f64 / 100.0);
    let state_cls = mux::priority_mux(
        [(pct >= 90, " is-danger"), (pct >= 70, " is-warn")],
        "",
    );
    format!(
        r#"<button type="button" class="composer-context-ring{state_cls}" data-open-drawer="context" title="上下文占用 {pct}% · 点击查看预算与 /compact" aria-label="上下文占用 {pct}%"><svg class="composer-context-ring-svg" width="26" height="26" viewBox="0 0 26 26" aria-hidden="true"><circle cx="13" cy="13" r="{radius}" fill="none" stroke="currentColor" stroke-opacity="0.16" stroke-width="2.6"/><circle class="composer-context-ring-arc" cx="13" cy="13" r="{radius}" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-dasharray="{circumference:.2}" stroke-dashoffset="{offset:.2}" transform="rotate(-90 13 13)"/></svg><span class="composer-context-ring-num">{pct}</span></button>"#
    )
}

fn emit_composer_quick_toolbar(
    vm: &ComposerDockViewModel<'_>,
) -> String {
    let img_lbl = mux::mux2_lazy(
        vm.pending_image_count > 0,
        vm.pending_image_count,
        |n| format!("+图片 ({n})"),
        |_| "+图片".to_string(),
    );
    let clean_model = vm.active_model.trim();
    let clean_provider = vm.active_provider.trim();
    let btn_lbl = mux::mux2_owned(
        clean_model.is_empty(),
        clean_provider.to_string(),
        clean_model.to_string(),
    );
    let tooltip_lbl = mux::mux2_owned(
        clean_model.is_empty(),
        clean_provider.to_string(),
        mux::mux2_owned(
            clean_provider.is_empty(),
            clean_model.to_string(),
            format!("{clean_model} · {clean_provider}"),
        ),
    );
    let img_label = escape_html(&img_lbl);
    let model_label = escape_html(&btn_lbl);
    let model_tooltip = escape_html(&tooltip_lbl);
    let context_ring = render_context_ring(vm.context_pct);
    let speed_pill = mux::mux_opt_lazy(
        vm.token_speed_label.as_deref(),
        |spd| {
            format!(
                r#"<span class="composer-speed-pill tabular" title="当前输出速度">{}</span>"#,
                escape_html(spd)
            )
        },
        String::new,
    );
    let more_cls = mux::mux2(vm.composer_more_open, " is-open", "");
    let more_aria = mux::mux2(vm.composer_more_open, "true", "false");
    let more_lbl = mux::mux2(vm.composer_more_open, "收起 ▴", "设置 ▾");
    let plus_cls = mux::mux2(vm.composer_plus_open, " is-open", "");
    let plus_aria = mux::mux2(vm.composer_plus_open, "true", "false");
    let clean_eff = vm.active_effort.trim();
    let clean_inherited = vm.effective_effort.trim();
    let eff_lbl_raw = mux::mux2_owned(
        !clean_eff.is_empty(),
        format!("思考 · {}", resolve_v2_effort_display(clean_eff).short_label),
        mux::mux2_owned(
            !clean_inherited.is_empty(),
            format!(
                "思考 · {}",
                resolve_v2_effort_display(clean_inherited).short_label
            ),
            "思考 · 默认".to_string(),
        ),
    );
    let eff_profile = resolve_v2_model_effort_profile(vm.active_model, vm.active_protocol);
    let eff_tooltip_raw = mux::mux2_owned(
        !clean_eff.is_empty(),
        format!(
            "思考深度：{} · {}",
            resolve_v2_effort_display(clean_eff).full_label,
            eff_profile.label
        ),
        mux::mux2_owned(
            !clean_inherited.is_empty(),
            format!(
                "思考深度：默认（{}） · {}",
                resolve_v2_effort_display(clean_inherited).full_label,
                eff_profile.label
            ),
            format!("思考深度：跟随默认 · {}", eff_profile.label),
        ),
    );
    let eff_btn_label = escape_html(&eff_lbl_raw);
    let eff_tooltip = escape_html(&eff_tooltip_raw);
    let eff_open_cls = mux::mux2(vm.composer_effort_open, " is-open", "");
    let eff_aria = mux::mux2(vm.composer_effort_open, "true", "false");
    let mode_toggle_html = mux::mux2_lazy(
        vm.can_toggle_tech_master_mode,
        (),
        |_| {
            let mode_open_cls = mux::mux2(vm.composer_mode_open, " is-open", "");
            let mode_aria = mux::mux2(vm.composer_mode_open, "true", "false");
            let active_cls = mux::mux2(vm.active_tech_master_mode, " is-active", "");
            let lbl = mux::mux2(vm.active_tech_master_mode, "技术大师", "交互 Agent");
            let title = mux::mux2(
                vm.active_tech_master_mode,
                "当前模式：技术大师（点击切换）",
                "当前模式：交互 Agent（点击切换）",
            );
            let mode_ic = mux::mux2_lazy(
                vm.active_tech_master_mode,
                (),
                |_| render_icon_svg(IconId::AgentTechMaster, 14, DotSemantic::None),
                |_| render_icon_svg(IconId::AgentExplicit, 14, DotSemantic::None),
            );
            format!(
                r#"<button type="button" class="composer-select composer-mode-toggle{active_cls}{mode_open_cls}" id="btn-composer-mode" data-ui-act="toggle-composer-mode" aria-haspopup="menu" aria-expanded="{mode_aria}" aria-controls="ha-composer-mode-pop" title="{title}">{mode_ic}<span>{lbl}</span><span class="composer-mode-caret" aria-hidden="true">▾</span></button>"#
            )
        },
        |_| String::new(),
    );
    format!(
        r#"<button type="button" class="composer-icon-btn comp-plus{plus_cls}" id="btn-composer-plus" data-ui-act="toggle-composer-plus" aria-expanded="{plus_aria}" aria-controls="ha-composer-plus-pop" title="工具与能力扩展" aria-label="工具与能力">＋</button>{mode_toggle_html}<button type="button" class="composer-select composer-provider-picker-btn" data-open-drawer="model_picker" title="{model_tooltip}" aria-label="当前模型：{model_tooltip}">{model_label}</button><button type="button" class="composer-select composer-effort-btn{eff_open_cls}" id="btn-composer-effort" data-ui-act="toggle-composer-effort" aria-expanded="{eff_aria}" aria-controls="ha-composer-effort-pop" title="{eff_tooltip}" aria-label="{eff_tooltip}">{eff_btn_label}</button>{context_ring}{speed_pill}<button type="button" class="composer-ctx-pill composer-more-btn{more_cls}" data-toggle-fold="composer_more" aria-expanded="{more_aria}" title="展开或收起设置">{more_lbl}</button><span hidden data-composer-img-label="{img_label}"></span>"#,
    )
}

fn emit_composer_advanced_row(
    vm: &ComposerDockViewModel<'_>,
    alt: &V2BusySecondaryRule,
) -> String {
    mux::mux2_lazy(
        vm.composer_more_open,
        (),
        |_| {
            let path_lbl = mux::mux2_lazy(
                vm.allowed_paths_count > 0,
                vm.allowed_paths_count,
                |n| format!("目录 ({n})"),
                |_| "目录".to_string(),
            );
            let mcp_lbl = mux::mux2_lazy(
                vm.selected_mcp_servers.is_empty(),
                vm.selected_mcp_servers.len(),
                |_| "MCP".to_string(),
                |n| format!("MCP · {n}"),
            );
            let mcp_cls = mux::mux2(vm.selected_mcp_servers.is_empty(), "", " active");
            let turbo_cls = mux::mux2(vm.turbo_enabled, " active", "");
            let is_queue = vm.busy_input_mode == "queue";
            let next_busy = mux::mux2(is_queue, "steer", "queue");
            let busy_lbl = mux::mux2(is_queue, "忙碌: Queue", "忙碌: Steer");
            let path_label = escape_html(&path_lbl);
            let paths_btn_html = mux::mux2_lazy(
                vm.turbo_enabled,
                (),
                |_| String::new(),
                |_| {
                    format!(
                        r#"<button type="button" class="composer-ctx-pill" data-ui-act="open-paths-modal" title="管理免审批授权目录">{path_label}</button>"#
                    )
                },
            );
            let mcp_label = escape_html(&mcp_lbl);
            format!(
                r#"<div class="composer-advanced">{paths_btn_html}<button type="button" class="composer-mcp-picker-btn{mcp_cls}" data-open-drawer="mcp_picker" title="按需启用本轮 MCP 工具">{mcp_label}</button><button type="button" class="turbo-pill{turbo_cls}" data-ui-act="toggle-turbo" title="切换 Turbo 免审批沙箱模式">Turbo</button><button type="button" class="composer-ctx-pill" data-bop="runtime:global:set_busy_input_mode" data-bop-arg1="{next_busy}" title="切换 Agent 忙碌时默认排队 (Queue) 或热转向 (Steer)">{busy_lbl}</button><button type="button" class="subtle-btn composer-alt-mode-btn" data-ui-act="{}" title="{}" aria-label="{}">{}</button></div>"#,
                alt.act,
                escape_html(alt.title),
                escape_html(alt.title),
                alt.label,
            )
        },
        |_| String::new(),
    )
}

fn emit_composer_effort_popover(vm: &ComposerDockViewModel<'_>) -> String {
    let profile = resolve_v2_model_effort_profile(vm.active_model, vm.active_protocol);
    let pills = render_effort_pills_html(
        vm.active_effort,
        vm.effective_effort,
        vm.active_model,
        vm.active_protocol,
    );
    let worker_eff_fallback = mux::mux2(
        vm.effective_worker_effort.trim().is_empty(),
        "medium",
        vm.effective_worker_effort.trim(),
    );
    let worker_pills = render_effort_pills_html_for_op(
        "provider::set_worker_effort",
        vm.worker_effort,
        worker_eff_fallback,
        vm.active_model,
        vm.active_protocol,
    );
    let model_lbl = mux::mux2_owned(
        vm.active_model.trim().is_empty(),
        vm.active_provider.to_string(),
        vm.active_model.to_string(),
    );
    format!(
        r#"<div class="popover composer-effort-pop is-open" id="ha-composer-effort-pop" role="menu" aria-label="选择思考深度"><div class="pop-title composer-effort-pop-head"><span>编排者思考深度 · {}</span><span class="v2-pick-meta">{}</span></div><div class="composer-effort-pills">{pills}</div><div class="v2-prov-effort-divider"><div class="pop-title composer-effort-pop-head"><span>Spawn Worker 思考深度</span><span class="v2-pick-meta">默认中 · medium</span></div><div class="composer-effort-pills">{worker_pills}</div></div></div>"#,
        escape_html(profile.label),
        escape_html(&model_lbl),
    )
}

fn emit_composer_mode_popover(vm: &ComposerDockViewModel<'_>) -> String {
    let normal_active = !vm.active_tech_master_mode;
    let tm_active = vm.active_tech_master_mode;
    let normal_cls = mux::mux2(normal_active, " is-active", "");
    let tm_cls = mux::mux2(tm_active, " is-active", "");
    let normal_checked = mux::mux2(normal_active, "true", "false");
    let tm_checked = mux::mux2(tm_active, "true", "false");
    let normal_check = mux::mux2(normal_active, "✓", "");
    let tm_check = mux::mux2(tm_active, "✓", "");
    let explicit_ic = render_icon_svg(IconId::AgentExplicit, 15, DotSemantic::None);
    let tm_ic = render_icon_svg(IconId::AgentTechMaster, 15, DotSemantic::None);
    format!(
        r#"<div class="popover composer-mode-pop is-open" id="ha-composer-mode-pop" role="menu" aria-label="选择对话模式"><div class="pop-title composer-mode-pop-head"><span>对话模式</span></div><button type="button" class="composer-mode-option{normal_cls}" role="menuitemradio" aria-checked="{normal_checked}" data-set-agent-mode="normal"><span class="composer-mode-option-ic">{explicit_ic}</span><span class="composer-mode-option-body"><span class="composer-mode-option-title">交互 Agent</span><span class="composer-mode-option-sub">日常对话与任务编排</span></span><span class="composer-mode-check" aria-hidden="true">{normal_check}</span></button><button type="button" class="composer-mode-option{tm_cls}" role="menuitemradio" aria-checked="{tm_checked}" data-set-agent-mode="tech_master"><span class="composer-mode-option-ic">{tm_ic}</span><span class="composer-mode-option-body"><span class="composer-mode-option-title">技术大师</span><span class="composer-mode-option-sub">架构诊断与自演进模式</span></span><span class="composer-mode-check" aria-hidden="true">{tm_check}</span></button></div>"#
    )
}

fn emit_composer_plus_popover(vm: &ComposerDockViewModel<'_>) -> String {
    let slot_title = mux::mux2(
        vm.is_android_bridge,
        "本机能力扩展槽（Android）",
        "能力与快捷入口",
    );
    let tiles_html = mux::priority_mux(
        [
            (
                vm.is_android_bridge,
                r#"<button type="button" class="cap-tile" data-open-drawer="mobile_exec"><span class="cap-tile-lbl">手机执行</span><span class="cap-tile-sub">屏幕 / Shell / 浏览器</span></button><button type="button" class="cap-tile" data-android-cmd="openPermissionSetup"><span class="cap-tile-lbl">系统权限</span><span class="cap-tile-sub">无障碍 / Shizuku</span></button><button type="button" class="cap-tile" data-android-cmd="openFileBrowser" data-android-tab="workspace"><span class="cap-tile-lbl">文件与存储</span><span class="cap-tile-sub">工作区 / 挂载目录</span></button>"#,
            ),
            (
                vm.is_remote_ui_only,
                r#"<button type="button" class="cap-tile" data-route="nav.settings.client"><span class="cap-tile-lbl">远端节点</span><span class="cap-tile-sub">连接与主机</span></button><button type="button" class="cap-tile" data-open-drawer="allowed_paths"><span class="cap-tile-lbl">允许目录</span><span class="cap-tile-sub">免审批边界</span></button><button type="button" class="cap-tile" data-goto-panel="stats"><span class="cap-tile-lbl">用量统计</span><span class="cap-tile-sub">Token 与费用</span></button>"#,
            ),
        ],
        r#"<button type="button" class="cap-tile" data-open-drawer="mobile_exec"><span class="cap-tile-lbl">手机执行</span><span class="cap-tile-sub">屏幕 / Shell / 浏览器</span></button><button type="button" class="cap-tile" data-open-drawer="allowed_paths"><span class="cap-tile-lbl">允许目录</span><span class="cap-tile-sub">免审批边界</span></button><button type="button" class="cap-tile" data-route="nav.settings.client"><span class="cap-tile-lbl">远端节点</span><span class="cap-tile-sub">连接与主机</span></button>"#,
    );
    format!(
        r#"<div class="popover is-open" id="ha-composer-plus-pop" role="menu" aria-label="能力与注入"><div class="pop-title"><span>{slot_title}</span></div><div class="cap-grid">{tiles_html}</div><div class="pop-title" style="padding-top:4px;"><span>注入与附件</span></div><div class="pop-list"><button type="button" class="pop-row" role="menuitem" data-bridge-pick="pick_photo"><span>上传或粘贴截图</span><span class="muted">图片</span></button><button type="button" class="pop-row" role="menuitem" data-ui-act="prefill-skill"><span>调用 Skill ($)</span><span class="muted">技能指令</span></button><button type="button" class="pop-row" role="menuitem" data-open-drawer="mcp_picker"><span>MCP 工具服务器</span><span class="muted">按需挂载</span></button></div></div>"#
    )
}

fn emit_composer_input_bar(vm: &ComposerDockViewModel<'_>) -> String {
    let placeholder = mux::mux2_owned(
        vm.scene == PrimaryScene::CeoOriginHome,
        format!(
            "向 {} 下达跨项目指令、粘贴截图，/ 内置命令，$ 调用 Skill...",
            vm.active_session_label
        ),
        format!(
            "向 {} 发送需求、粘贴截图或 / 斜杠命令...",
            vm.active_session_label
        ),
    );
    let alt = lookup_v2_busy_secondary_action(vm.busy_input_mode);
    let send_title = alt.send_title;
    let quick_buttons = emit_composer_quick_toolbar(vm);
    let advanced_row = emit_composer_advanced_row(vm, alt);
    let stop_btn = mux::mux2_lazy(
        vm.session_has_live_task,
        vm.active_agent_key,
        |ak| {
            let ak_esc = escape_html(ak);
            format!(
                r#"<button type="button" id="ha-composer-stop" class="composer-stop-btn" data-bop="runtime:{ak_esc}:stop_agent" title="停止当前会话执行与重试" aria-label="停止"><svg width="12" height="12" viewBox="0 0 12 12" fill="currentColor" aria-hidden="true"><rect x="2" y="2" width="8" height="8" rx="1.5"/></svg></button>"#
            )
        },
        |_| String::new(),
    );
    format!(
        r#"<form class="composer" id="ha-composer-form" aria-label="指令输入栏"><textarea id="ha-composer-input" rows="2" placeholder="{}" aria-label="输入消息">{}</textarea><div class="composer-toolbar"><div class="composer-toolbar-left composer-pill-bar">{quick_buttons}</div><div class="composer-toolbar-right">{stop_btn}<button type="button" id="ha-composer-send" class="send-btn composer-send-btn" data-ui-act="submit-prompt" title="{}" aria-label="发送"><svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 13V3M3.5 7.5L8 3l4.5 4.5"/></svg></button></div></div>{advanced_row}</form>"#,
        escape_html(&placeholder),
        escape_html(vm.draft),
        escape_html(send_title),
    )
}

fn emit_composer_dock_html(vm: ComposerDockViewModel<'_>) -> Result<String, String> {
    let mut out = String::with_capacity(4200);
    out.push_str(r#"<footer id="ha-composer-dock" class="ha-composer-zone" aria-label="指令输入与快捷控制栏">"#);

    out.push_str(&mux::mux2_lazy(
        vm.new_session_dialog_open,
        &vm,
        |vm| {
            let role_buttons = mux::mux2_lazy(
                vm.is_self_source_project,
                vm,
                |vm| {
                    let pid = escape_html(&vm.self_source_project_id);
                    format!(
                        r#"<button type="button" class="new-session-dialog-btn is-primary" data-confirm-new-main-session="{pid}:explicit">交互主会话</button><button type="button" class="new-session-dialog-btn is-primary" data-confirm-new-main-session="{pid}:tech_master">TechMaster 主会话</button>"#
                    )
                },
                |vm| {
                    format!(
                        r#"<button type="button" class="new-session-dialog-btn is-primary" data-confirm-new-main-session="{}">新建主会话</button>"#,
                        escape_html(vm.active_agent_key),
                    )
                },
            );
            format!(
                r#"<div class="new-session-dialog" role="dialog" aria-label="新建主会话"><div class="new-session-dialog-title">新建会话<span class="new-session-dialog-sub">创建全新 session ID 与独立 journal，旧会话归档为历史</span></div><div class="new-session-dialog-actions">{role_buttons}<button type="button" class="new-session-dialog-btn" data-ui-act="cancel-new-session">取消</button></div></div>"#
            )
        },
        |_| String::new(),
    ));

    let skill_scope_label = |scope: &str| {
        mux::priority_mux(
            [
                (scope == "workspace" || scope == "project_override", "项目"),
                (scope == "humanagent" || scope == "hot_override", "内置"),
            ],
            "全局",
        )
    };
    let skill_query = vm
        .draft
        .rsplit_once(char::is_whitespace)
        .map(|(_, tok)| tok)
        .unwrap_or(vm.draft)
        .strip_prefix('$')
        .unwrap_or("")
        .to_ascii_lowercase();
    let dynamic_skills_html: String = vm
        .slash_skills
        .iter()
        .filter(|s| {
            s.user_invocable
                && (skill_query.is_empty()
                    || s.name.to_ascii_lowercase().contains(&skill_query))
        })
        .map(|s| {
            let cmd = format!("${}", s.name);
            let badge = skill_scope_label(&s.scope);
            format!(
                r#"<button type="button" class="group-item" data-slash-cmd="{}"><strong>{}</strong><span style="font-size:11.5px;color:var(--text-muted);">[{}] {}</span></button>"#,
                escape_html(&cmd),
                escape_html(&cmd),
                badge,
                escape_html(&s.description),
            )
        })
        .collect();
    // Interactive roles own exactly one active `main` session; `/side` sub-sessions are retired.
    let slash_builtins_html = format!(
        r#"<button type="button" class="group-item" data-slash-cmd="/new"><strong>/new</strong><span style="font-size:11.5px;color:var(--text-muted);">重置主会话（旧上下文归档为历史）</span></button><button type="button" class="group-item" data-slash-cmd="/compact"><strong>/compact</strong><span style="font-size:11.5px;color:var(--text-muted);">无损压缩历史轮次至 L3 Checkpoint</span></button><button type="button" class="group-item" data-slash-cmd="/clear"><strong>/clear</strong><span style="font-size:11.5px;color:var(--text-muted);">清空当前会话上下文与排队/MCP/附图/引用</span></button>"#
    );
    let slash_popup_html = format!(
        r#"<div class="slash-popup group-box" style="margin-bottom:8px;max-height:240px;overflow-y:auto;">{slash_builtins_html}</div>"#
    );
    let skill_popup_html = format!(
        r#"<div class="slash-popup group-box" style="margin-bottom:8px;max-height:240px;overflow-y:auto;">{dynamic_skills_html}</div>"#
    );
    out.push_str(mux::mux2(
        vm.skill_menu_open && !dynamic_skills_html.is_empty(),
        skill_popup_html.as_str(),
        mux::mux2(vm.slash_menu_open, slash_popup_html.as_str(), ""),
    ));

    out.push_str(&render_selected_mcp_pills_bar(vm.selected_mcp_servers));

    out.push_str(&mux::mux2_lazy(
        vm.pending_image_count > 0,
        vm.pending_image_count,
        |n| {
            format!(
                r#"<div class="target-ref-pill" style="display:flex;align-items:center;justify-content:space-between;padding:6px 11px;margin-bottom:7px;border-radius:10px;background:var(--surface);font-size:12px;color:var(--text);"><span>{}</span><button type="button" class="text-link-mini" data-ui-act="clear-images">移除附图 ×</button></div>"#,
                render_dot_label(
                    DotSemantic::Normal,
                    &format!("已附 {n} 张图片/截图（随下一条指令直传）"),
                    true
                )
            )
        },
        |_| String::new(),
    ));

    out.push_str(&mux::mux2_lazy(
        vm.queued_prompts.is_empty(),
        &vm,
        |_| String::new(),
        |vm| {
            let mut bar_btns = mux::mux_opt_lazy(
                vm.queued_items.first(),
                |first| {
                    let (op_s, op_d) = (
                        format!("chat_queue:{}:steer", first.id),
                        format!("chat_queue:{}:delete", first.id),
                    );
                    format!(
                        "{}{}",
                        render_chip_btn(&ChipBtn::bop("立即插队", &op_s, None, false)),
                        render_chip_btn(&ChipBtn::bop("×", &op_d, None, false))
                    )
                },
                String::new,
            );
            let merge_lbl = format!("合并 Steer ({})", vm.queued_prompts.len());
            bar_btns.push_str(&render_chip_btn(&ChipBtn::attr(
                &merge_lbl,
                "data-ui-act",
                "merge-steer-queue",
                true,
            )));
            format!(
                r#"<div class="queued-steer-bar" style="display:flex;align-items:center;justify-content:space-between;gap:8px;padding:7px 12px;margin-bottom:8px;border-radius:12px;background:var(--surface);border:1px solid color-mix(in srgb, var(--text) 9%, transparent);font-size:12px;"><span style="min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">{} · 「{}」</span><div style="display:flex;align-items:center;gap:6px;flex-shrink:0;">{bar_btns}</div></div>"#,
                render_dot_label(DotSemantic::Normal, "排队待发", true),
                escape_html(&vm.queued_prompts[0]),
            )
        },
    ));

    out.push_str(&mux::mux_opt_lazy(
        vm.target_ref,
        |tref| {
            let mode_lbl = mux::mux2(tref.mode == "ask", "定向询问", "定向指示");
            format!(
                r#"<div class="target-ref-pill" style="display:flex;align-items:center;justify-content:space-between;padding:6px 11px;margin-bottom:7px;border-radius:10px;background:var(--surface);font-size:12px;color:var(--text);"><span><strong>[{mode_lbl}]</strong> {}</span><button type="button" class="text-link-mini" data-ui-act="clear-target-ref">取消 ×</button></div>"#,
                escape_html(&tref.title)
            )
        },
        String::new,
    ));

    out.push_str(&mux::mux2_lazy(
        vm.composer_plus_open,
        &vm,
        emit_composer_plus_popover,
        |_| String::new(),
    ));

    out.push_str(&mux::mux2_lazy(
        vm.composer_effort_open,
        &vm,
        emit_composer_effort_popover,
        |_| String::new(),
    ));

    out.push_str(&mux::mux2_lazy(
        vm.can_toggle_tech_master_mode && vm.composer_mode_open,
        &vm,
        emit_composer_mode_popover,
        |_| String::new(),
    ));

    out.push_str(&mux::mux2_lazy(
        vm.scene == PrimaryScene::ImplicitReadonlyDrill,
        &vm,
        emit_composer_drill_lock,
        |vm| emit_composer_input_bar(vm),
    ));
    out.push_str("</footer>");

    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ComposerSurfaceKind {
    Dock,
    InjectDrawer,
}

#[derive(Clone, Copy)]
pub struct ComposerSurfaceReq<'a> {
    kind: ComposerSurfaceKind,
    store: &'a UiV2AppStore,
}

impl<'a> ComposerSurfaceReq<'a> {
    pub const fn dock(store: &'a UiV2AppStore) -> Self {
        Self { kind: ComposerSurfaceKind::Dock, store }
    }

    pub const fn inject_drawer(store: &'a UiV2AppStore) -> Self {
        Self { kind: ComposerSurfaceKind::InjectDrawer, store }
    }
}

pub struct ValidatedComposerSurface<'a> {
    dock_vm: Option<ComposerDockViewModel<'a>>,
    store: &'a UiV2AppStore,
}

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for ComposerSurfaceReq<'a> {
    type Output = ValidatedComposerSurface<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        let dock_vm = mux::mux2_lazy(
            req.kind == ComposerSurfaceKind::Dock,
            req.store,
            |store| project_composer_vm(store).map(Some),
            |_| Ok(None),
        )?;
        Ok(ValidatedComposerSurface { dock_vm, store: req.store })
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for ValidatedComposerSurface<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, vm: Self) -> Result<String, String> {
        mux::mux_opt_lazy(
            vm.dock_vm,
            emit_composer_dock_html,
            || Ok(emit_composer_inject_drawer_html(vm.store)),
        )
    }
}

pub const CHIP_CHAIN_UI_V2_COMPOSER_INJECT_CIRCUIT: ChipChainSpec<2> = ChipChainSpec::new(
    "UiV2ComposerInjectCircuit",
    "composer_surface_req",
    "composer_surface_html",
    [
        ChipStepSpec::new("ui_l0_view_guard", "composer_surface_req", "composer_surface_vm", Effect::Pure),
        ChipStepSpec::new("ui_l0_dom_projection", "composer_surface_vm", "composer_surface_html", Effect::Pure),
    ],
);

pub fn ui_v2_composer_inject_circuit<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, ComposerSurfaceReq<'a>, String> {
    Chain2::new(
        &CHIP_CHAIN_UI_V2_COMPOSER_INJECT_CIRCUIT,
        ui_l0_view_guard,
        ui_l0_dom_projection,
    )
}

pub fn render_composer_dock_chip(store: &UiV2AppStore) -> Result<String, String> {
    ui_v2_composer_inject_circuit()
        .run(&UI_V2_CHIP_POLICY_TABLE, ComposerSurfaceReq::dock(store))
}

pub fn render_composer_inject_drawer_chip(store: &UiV2AppStore) -> String {
    ui_v2_composer_inject_circuit()
        .run(
            &UI_V2_CHIP_POLICY_TABLE,
            ComposerSurfaceReq::inject_drawer(store),
        )
        .unwrap_or_default()
}

fn emit_composer_inject_drawer_html(store: &UiV2AppStore) -> String {
    let mut media_tiles = vec![
        BentoTileSpec {
            key: "pick_photo".into(),
            title: "相册与截图直传".into(),
            subtitle: "支持选图或直接粘贴截图".into(),
            icon: IconId::ToolMedia,
            dot: DotSemantic::Normal,
            action_hint: Some("选图 ›".into()),
        },
    ];
    media_tiles.extend(mux::mux2_owned(
        store.provider_model.turbo_enabled,
        Vec::new(),
        vec![BentoTileSpec {
            key: "grant_folder".into(),
            title: "授权工作区目录".into(),
            subtitle: "加入免审批安全边界".into(),
            icon: IconId::ActFolder,
            dot: DotSemantic::None,
            action_hint: Some("管理 ›".into()),
        }],
    ));
    let is_steer = store.busy_input_mode == "steer";
    let next_mode = mux::mux2(is_steer, "queue", "steer");
    let busy_rows = vec![PlanarGroupRow {
        leading_icon: None,
        title: "Agent 忙碌时追加指令策略".into(),
        subtitle: Some("Queue 排队顺序执行 · Steer 实时热插队转向".into()),
        trailing_text: Some(
            mux::mux2(is_steer, "当前：Steer 插队 ›", "当前：Queue 排队 ›").into(),
        ),
        trailing_dot: DotSemantic::Normal,
        action_attr: Some(("data-bop-busy".into(), next_mode.into())),
        highlighted: false,
    }];

    let mut out = String::with_capacity(3800);
    out.push_str(&render_sec_label("多模态附件与目录授权", "Multimodal"));
    out.push_str(&render_bento_grid("data-bridge-pick", &media_tiles));
    out.push_str(&render_planar_group_box(&busy_rows));
    out.push_str(&render_mcp_picker_chip(&store.mcp_servers, &store.mcp_candidates, &store.selected_mcp_servers, false));
    out.push_str(&render_sec_label_spaced("Provider · 模型", "Model", 12));
    out.push_str(&render_provider_model_picker_with_pool(
        &store.provider_model,
        &store.provider_pool,
        &store.provider_ui_picker_provider,
        false,
        true,
    ));
    out
}

pub fn render_model_picker_drawer_chip(store: &UiV2AppStore) -> String {
    let mut out = String::with_capacity(2400);
    out.push_str(&render_sec_label("Provider · 模型路由选择", "Model"));
    out.push_str(&render_provider_model_picker_with_pool(
        &store.provider_model,
        &store.provider_pool,
        &store.provider_ui_picker_provider,
        false,
        true,
    ));
    out
}

pub fn render_mcp_picker_drawer_chip(store: &UiV2AppStore) -> String {
    render_mcp_picker_chip(
        &store.mcp_servers,
        &store.mcp_candidates,
        &store.selected_mcp_servers,
        false,
    )
}

pub fn render_allowed_paths_drawer_chip(store: &UiV2AppStore) -> String {
    let mut out = String::with_capacity(1800);
    out.push_str(&render_sec_label("免审批授权目录 (Allowed Paths)", "Sandbox"));
    let primary = mux::mux2(
        store.agent_primary_path.trim().is_empty(),
        "默认当前项目工作区根目录",
        store.agent_primary_path.as_str(),
    );
    let mut rows = vec![PlanarGroupRow::static_kv(
        "主工作目录",
        primary.to_string(),
        DotSemantic::Normal,
    )];
    for p in &store.allowed_paths {
        rows.push(PlanarGroupRow::interactive(
            Some((IconId::ActFolder, DotSemantic::Normal)),
            p.clone(),
            Some("免审批读写已授权".to_string()),
            "移除",
            "data-bop",
            format!("allowed_path:{}:remove", p),
        ));
    }
    out.push_str(&render_planar_group_box(&rows));
    out.push_str(r#"<div class="v2-ask-custom-row" style="margin-top:10px;"><input type="text" id="ha-allowed-path-input" class="v2-ask-custom-input" placeholder="输入需授权的绝对目录路径，例如 /Volumes/extension/docs …" autocomplete="off" /><button type="button" class="v2-ask-custom-send" data-ui-act="submit-allowed-path">添加授权</button></div>"#);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{PendingSubmissionEntry, UiV2Action};

    #[test]
    fn renders_slash_popup_queued_steer_bar_and_multimodal_mc09_mc11_drawer() {
        let mut store = UiV2AppStore::new(392);
        store
            .apply_action(UiV2Action::ComposerInput {
                text: "/co".into(),
            })
            .unwrap();
        let dock = render_composer_dock_chip(&store).unwrap();
        assert!(dock.contains("/compact"));
        assert!(dock.contains("合并 Steer (1)"));
        assert!(dock.contains("立即插队"));
        assert!(!dock.contains("class=\"bottom-origin-dock\""));
        assert!(dock.contains("data-open-drawer=\"model_picker\""));
        assert!(dock.contains("id=\"ha-composer-send\""));
        assert!(dock.contains("id=\"btn-composer-plus\""));
        assert!(!dock.contains("id=\"ha-composer-plus-pop\""));

        store.apply_action(UiV2Action::ToggleComposerPlus).unwrap();
        let plus_desktop = render_composer_dock_chip(&store).unwrap();
        assert!(plus_desktop.contains("id=\"ha-composer-plus-pop\""));
        assert!(plus_desktop.contains(r#"data-open-drawer="mobile_exec""#));
        assert!(plus_desktop.contains(r#"data-open-drawer="allowed_paths""#));
        assert!(plus_desktop.contains(r#"data-ui-act="prefill-skill""#));
        assert!(plus_desktop.contains(r#"data-open-drawer="mcp_picker""#));

        store.bootstrap.platform = crate::ops::ClientPlatform::Android;
        let plus_android = render_composer_dock_chip(&store).unwrap();
        assert!(plus_android.contains(r#"data-open-drawer="mobile_exec""#));
        assert!(plus_android.contains(r#"data-android-cmd="openPermissionSetup""#));
        assert!(plus_android.contains(r#"data-android-cmd="openFileBrowser""#));

        let drawer = render_composer_inject_drawer_chip(&store);
        assert!(drawer.contains("相册与截图直传"));
        assert!(drawer.contains("按需 MCP 插件选择"));
        assert!(drawer.contains("Queue 排队"));
        assert!(drawer.contains("v2-prov-picker-grid"));
        assert!(drawer.contains("Codex OAuth"));
        assert!(!drawer.contains("3b82f6"));
    }

    #[test]
    fn composer_model_picker_defaults_to_model_and_keeps_provider_in_tooltip() {
        let mut store = UiV2AppStore::new(392);
        store.provider_model.active_provider = "RCC Responses".into();
        store.provider_model.active_model = "omlx.DeepSeek-V4.1-Flash-1214-abliterated".into();
        let dock = render_composer_dock_chip(&store).unwrap();
        assert!(
            dock.contains(
                r#"title="omlx.DeepSeek-V4.1-Flash-1214-abliterated · RCC Responses" aria-label="当前模型：omlx.DeepSeek-V4.1-Flash-1214-abliterated · RCC Responses">omlx.DeepSeek-V4.1-Flash-1214-abliterated</button>"#
            ),
            "expected model-first button text with provider in tooltip, got: {dock}"
        );

        store.provider_model.active_model = "   ".into();
        let fallback_dock = render_composer_dock_chip(&store).unwrap();
        assert!(
            fallback_dock.contains(
                r#"title="RCC Responses" aria-label="当前模型：RCC Responses">RCC Responses</button>"#
            ),
            "expected provider fallback when model is empty, got: {fallback_dock}"
        );
    }

    #[test]
    fn turbo_mode_hides_directory_boundary_controls_while_standard_mode_keeps_them() {
        let mut store = UiV2AppStore::new(1440);
        store
            .apply_action(UiV2Action::ToggleFold {
                fold_key: "composer_more".into(),
            })
            .unwrap();
        store.provider_model.turbo_enabled = false;
        let std_dock = render_composer_dock_chip(&store).unwrap();
        assert!(std_dock.contains("data-ui-act=\"open-paths-modal\""));
        let std_drawer = render_composer_inject_drawer_chip(&store);
        assert!(std_drawer.contains("授权工作区目录"));

        store.provider_model.turbo_enabled = true;
        let turbo_dock = render_composer_dock_chip(&store).unwrap();
        assert!(turbo_dock.contains("data-ui-act=\"toggle-turbo\""));
        assert!(!turbo_dock.contains("data-ui-act=\"open-paths-modal\""));
        let turbo_drawer = render_composer_inject_drawer_chip(&store);
        assert!(!turbo_drawer.contains("授权工作区目录"));
        assert!(turbo_drawer.contains("相册与截图直传"));
    }

    #[test]
    fn composer_shows_stop_button_only_when_session_has_live_task_or_intake() {
        let mut store = UiV2AppStore::new(392);
        store.active_agent_key = "global:ceo".into();
        let idle_dock = render_composer_dock_chip(&store).unwrap();
        assert!(!idle_dock.contains("id=\"ha-composer-stop\""));

        store.pending_submission = Some(PendingSubmissionEntry {
            agent_key: "global:ceo".into(),
            session_id: "main".into(),
            text: "test".into(),
            started_at_hint: "now".into(),
        });
        let live_dock = render_composer_dock_chip(&store).unwrap();
        assert!(live_dock.contains("id=\"ha-composer-stop\""));
        assert!(live_dock.contains(r#"data-bop="runtime:global:ceo:stop_agent""#));
    }

    #[test]
    fn composer_shows_token_speed_pill_when_session_has_telemetry() {
        let mut store = UiV2AppStore::new(1280);
        store.active_agent_key = "global:ceo".into();
        let idle = render_composer_dock_chip(&store).unwrap();
        assert!(!idle.contains("composer-speed-pill"), "{idle}");

        let task: ha_types::TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-spd-1",
            "agentKey": "global:ceo",
            "currentOwner": "global:ceo",
            "ownerEpoch": 1,
            "title": "Speed check",
            "directive": "run",
            "status": "running",
            "createdAt": "2026-12-27T00:00:00Z",
            "updatedAt": "2026-12-27T00:01:00Z"
        }))
        .unwrap();
        let _m = store.sse_store.upsert_task_snapshot(None, task);
        store.task_live_telemetry.insert(
            "task-spd-1".into(),
            crate::store::TaskLiveTelemetry {
                last_request_output_tokens: 1_200,
                last_request_latency_ms: 10_000,
                ..Default::default()
            },
        );
        let with_spd = render_composer_dock_chip(&store).unwrap();
        assert!(with_spd.contains(r#"class="composer-speed-pill tabular""#), "{with_spd}");
        assert!(with_spd.contains("120 tok/s"), "{with_spd}");
    }

    #[test]
    fn composer_hides_ambiguous_speed_with_multiple_workers_and_tracks_focused_worker() {
        let mut store = UiV2AppStore::new(1280);
        store.scene = PrimaryScene::ProjectExplicitSession;
        store.active_project_id = "proj-x".into();
        store.active_agent_key = "proj-x:implicit".into();
        store.active_session_id = "main".into();

        let mk_task = |tid: &str, parent: Option<&str>, role: Option<&str>, status: &str| -> ha_types::TaskSnapshot {
            serde_json::from_value(serde_json::json!({
                "taskId": tid,
                "projectId": "proj-x",
                "parentTaskId": parent,
                "subagentRole": role,
                "agentKey": "proj-x:implicit",
                "currentOwner": "proj-x:implicit",
                "sessionId": "main",
                "ownerEpoch": 1,
                "title": tid,
                "directive": "run",
                "status": status,
                "createdAt": "2026-12-27T00:00:00Z",
                "updatedAt": "2026-12-27T00:01:00Z"
            }))
            .unwrap()
        };
        let _outcome = store.sse_store.upsert_task_snapshot(None, mk_task("root-1", None, None, "waiting"));
        let _outcome = store.sse_store.upsert_task_snapshot(None, mk_task("worker-1", Some("root-1"), Some("worker"), "running"));
        let _outcome = store.sse_store.upsert_task_snapshot(None, mk_task("worker-2", Some("root-1"), Some("worker"), "running"));
        store.task_live_telemetry.insert(
            "worker-1".into(),
            crate::store::TaskLiveTelemetry {
                last_request_output_tokens: 100,
                last_request_latency_ms: 10_000,
                ..Default::default()
            },
        );
        store.task_live_telemetry.insert(
            "worker-2".into(),
            crate::store::TaskLiveTelemetry {
                last_request_output_tokens: 450,
                last_request_latency_ms: 10_000,
                ..Default::default()
            },
        );

        let overview_html = render_composer_dock_chip(&store).unwrap();
        assert!(
            !overview_html.contains("composer-speed-pill"),
            "must not hijack composer speed when 2+ workers run and root is waiting: {overview_html}"
        );

        store.session_subview = "workers".into();
        store.active_worker_focus = "worker-2".into();
        let focus_html = render_composer_dock_chip(&store).unwrap();
        assert!(focus_html.contains("45.0 tok/s"), "{focus_html}");
    }

    #[test]
    fn composer_renders_model_adapted_thinking_effort_button_and_popover() {
        let mut store = UiV2AppStore::new(1280);
        store.active_agent_key = "global:ceo".into();
        store.provider_model.active_model = "omlx.DeepSeek-V4.1-Flash-1214-abliterated".into();
        store.provider_model.active_protocol = "responses".into();
        store.provider_model.active_effort = "high".into();
        store.provider_model.effective_effort = "high".into();

        let closed_dock = render_composer_dock_chip(&store).unwrap();
        assert!(closed_dock.contains("id=\"btn-composer-effort\""), "{closed_dock}");
        assert!(closed_dock.contains("思考 · 高"), "{closed_dock}");
        assert!(!closed_dock.contains("id=\"ha-composer-effort-pop\""), "{closed_dock}");

        store.apply_action(UiV2Action::ToggleComposerEffort).unwrap();
        let ds_open = render_composer_dock_chip(&store).unwrap();
        assert!(ds_open.contains("id=\"ha-composer-effort-pop\""), "{ds_open}");
        assert!(ds_open.contains("DeepSeek 思考档"), "{ds_open}");
        assert!(ds_open.contains("Spawn Worker 思考深度"), "{ds_open}");
        assert!(ds_open.contains("data-bop=\"provider::set_worker_effort\""), "{ds_open}");
        assert!(!ds_open.contains("data-bop-arg1=\"xhigh\""), "{ds_open}");
        assert!(!ds_open.contains("data-bop-arg1=\"minimal\""), "{ds_open}");

        store.provider_model.active_model = "gpt-5.4".into();
        let gpt_open = render_composer_dock_chip(&store).unwrap();
        assert!(gpt_open.contains("Responses 扩展档"), "{gpt_open}");
        assert!(gpt_open.contains("data-bop-arg1=\"minimal\""), "{gpt_open}");
        assert!(gpt_open.contains("data-bop-arg1=\"xhigh\""), "{gpt_open}");

        store.apply_action(UiV2Action::CloseTransientPopovers).unwrap();
        assert!(!store.composer_effort_open);
    }

    #[test]
    fn composer_context_ring_tracks_live_root_and_focused_task_telemetry() {
        let mut store = UiV2AppStore::new(390);
        store.scene = PrimaryScene::ProjectExplicitSession;
        store.active_project_id = "proj-news".into();
        store.active_agent_key = "proj-news:explicit".into();
        store.active_session_id = "main".into();
        store.provider_model.context_used_tokens = 16_312;
        store.provider_model.context_limit_tokens = 262_144;

        let mk = |tid: &str, ak: &str, parent: Option<&str>, role: Option<&str>, status: &str| -> ha_types::TaskSnapshot {
            serde_json::from_value(serde_json::json!({
                "taskId": tid,
                "projectId": "proj-news",
                "parentTaskId": parent,
                "subagentRole": role,
                "agentKey": ak,
                "currentOwner": ak,
                "sessionId": "main",
                "ownerEpoch": 1,
                "title": tid,
                "directive": "run",
                "status": status,
                "createdAt": "2026-12-31T00:00:00Z",
                "updatedAt": "2026-12-31T00:01:00Z"
            }))
            .unwrap()
        };

        // Fallback when no live task telemetry exists: 16312 / 262144 = 6%.
        let fallback_html = render_composer_dock_chip(&store).unwrap();
        assert!(fallback_html.contains("上下文占用 6%"), "{fallback_html}");

        // Live own root task in Running/Waiting with telemetry overrides stale snapshot: 71480 / 262144 = 27%.
        let _m = store.sse_store.upsert_task_snapshot(
            None,
            mk("task-exp", "proj-news:explicit", None, None, "waiting"),
        );
        store.task_live_telemetry.insert(
            "task-exp".into(),
            crate::store::TaskLiveTelemetry {
                last_request_input_tokens: 71_480,
                context_window_tokens: 0,
                ..Default::default()
            },
        );
        let live_html = render_composer_dock_chip(&store).unwrap();
        assert!(live_html.contains("上下文占用 27%"), "{live_html}");

        // Focused worker / drill task uses its own telemetry & window.
        let _m = store.sse_store.upsert_task_snapshot(
            None,
            mk("task-w1", "proj-news:implicit", Some("task-exp"), Some("worker"), "running"),
        );
        store.task_live_telemetry.insert(
            "task-w1".into(),
            crate::store::TaskLiveTelemetry {
                last_request_input_tokens: 32_000,
                context_window_tokens: 96_000,
                ..Default::default()
            },
        );
        store.session_subview = "workers".into();
        store.active_worker_focus = "task-w1".into();
        let worker_html = render_composer_dock_chip(&store).unwrap();
        assert!(worker_html.contains("上下文占用 33%"), "{worker_html}");

        store.session_subview = "chat".into();
        store.active_worker_focus.clear();
        store.scene = PrimaryScene::ImplicitReadonlyDrill;
        store.active_drill_task_id = Some("task-w1".into());
        assert_eq!(store.resolve_active_context_usage().2, 33);
    }
}
