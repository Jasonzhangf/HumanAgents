//! Tier-2 Composite Surface Chip `C4 ComposerInjectChip` (`O12 UiCircuit2 + MC01 + MC04 + MC09 + MC11`).
//!
//! Renders the bottom Slash popup, attached image strip, opt-in MCP pills bar (`MC11`),
//! targeted task ask/instruct pill, FIFO queued prompts Steer bar, input pill bar,
//! 3-button origin dock, and multimodal + opt-in MCP + Provider/Model inject drawer.

// @chip:circuit-pure

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::{
    render_bento_grid, render_chip_btn, render_dot_label, render_mcp_picker_chip,
    render_planar_group_box, render_provider_model_picker_with_pool, render_sec_label,
    render_sec_label_spaced, render_selected_mcp_pills_bar, BentoTileSpec, ChipBtn, PlanarGroupRow,
};
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, PrimaryScene, UiL0DomProjection,
    UiL0ViewGuard, UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use crate::store::{QueuedPromptEntry, SlashSkillRow, TargetTaskRef, UiV2AppStore};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::operators::mux;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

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
        label: "Q",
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
    pub active_session_label: String,
    pub drill_owner_session: Option<&'a str>,
    pub drill_owner_label: Option<String>,
    pub active_scope_label: String,
    pub draft: &'a str,
    pub slash_menu_open: bool,
    pub skill_menu_open: bool,
    pub voice_listening: bool,
    pub pending_image_count: usize,
    pub is_ceo_agent: bool,
    pub is_multi_session_agent: bool,
    pub queued_prompts: &'a [String],
    pub queued_items: &'a [QueuedPromptEntry],
    pub selected_mcp_servers: &'a [String],
    pub slash_skills: &'a [SlashSkillRow],
    pub target_ref: Option<&'a TargetTaskRef>,
    pub context_pct: u64,
    pub busy_input_mode: &'a str,
}

fn project_composer_vm(store: &UiV2AppStore) -> Result<ComposerDockViewModel<'_>, String> {
    let active_session_label = store.session_display_label(&store.active_agent_key);
    let active_scope_label = mux::priority_mux_owned(
        [
            (store.scene == PrimaryScene::CeoOriginHome, format!("主页 · {active_session_label}")),
            (
                store.scene == PrimaryScene::ProjectExplicitSession,
                active_session_label.clone(),
            ),
        ],
        "任务详情只读视图".to_string(),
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
    let limit = store.provider_model.context_limit_tokens;
    let context_pct = mux::mux2_lazy(
        limit == 0,
        limit,
        |_| 0,
        |limit| {
            (u64::from(store.provider_model.context_used_tokens) * 100 / u64::from(limit)).min(100)
        },
    );
    Ok(ComposerDockViewModel {
        scene: store.scene,
        active_session_label,
        drill_owner_session,
        drill_owner_label,
        active_scope_label,
        draft: &store.composer_draft,
        slash_menu_open: store.slash_menu_open,
        skill_menu_open: store.skill_menu_open,
        voice_listening: store.voice_listening,
        pending_image_count: store.pending_images.len(),
        is_ceo_agent: store.is_ceo_agent_key(&store.active_agent_key),
        is_multi_session_agent: store.is_multi_session_agent_key(&store.active_agent_key),
        queued_prompts: &store.queued_prompts,
        queued_items: &store.queued_prompt_items,
        selected_mcp_servers: &store.selected_mcp_servers,
        slash_skills: &store.slash_skills,
        target_ref: store.target_task_ref.as_ref(),
        context_pct,
        busy_input_mode: &store.busy_input_mode,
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
                        &format!("跳转至 {lbl} 发指令 ↗"),
                        "data-select-session",
                        ak,
                        true,
                    ))
                },
                || {
                    render_chip_btn(&ChipBtn::attr(
                        "跳转至所属会话发指令 ↗",
                        "data-select-session",
                        ak,
                        true,
                    ))
                },
            )
        },
        || {
            render_chip_btn(&ChipBtn::attr(
                "← 返回上一会话发指令",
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
        r#"<div class="readonly-composer-lock" style="display:flex;align-items:center;justify-content:space-between;gap:10px;padding:10px 14px;border-radius:16px;background:#141414;color:#b8b8b8;font-size:12.5px;"><span>当前为任务详情与审计轨迹视图</span>{jump_btn}</div>"#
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
    let voice_dot = mux::mux2(
        vm.voice_listening,
        DotSemantic::Normal,
        DotSemantic::None,
    );
    let inject_title = mux::mux2_owned(
        vm.selected_mcp_servers.is_empty(),
        format!("多模态图片、按需 MCP 与模型上下文 ({}%)", vm.context_pct),
        format!(
            "多模态图片、MCP ({} 项已选) 与模型上下文 ({}%)",
            vm.selected_mcp_servers.len(),
            vm.context_pct
        ),
    );
    let alt = lookup_v2_busy_secondary_action(vm.busy_input_mode);
    let send_title = alt.send_title;
    format!(
        r#"<div class="composer-pill-bar" style="display:flex;align-items:center;gap:8px;padding:6px 8px;border-radius:24px;background:#161616;border:1px solid rgba(255,255,255,0.11);"><button type="button" class="corner-circle-btn" data-route="nav.composer_inject" title="{}" aria-label="展开多模态、按需 MCP 与模型注入">＋</button><input type="text" id="ha-composer-input" class="composer-text-input" value="{}" placeholder="{}" autocomplete="off" style="flex:1;min-width:0;background:transparent;border:none;color:#ffffff;font-size:14px;outline:none;" /><button type="button" class="corner-circle-btn" data-ui-act="toggle-voice" aria-label="语音输入">{}</button><button type="button" class="composer-alt-mode-btn" data-ui-act="{}" title="{}" aria-label="{}">{}</button><button type="button" class="corner-circle-btn is-send" data-ui-act="submit-prompt" title="{}" style="background:#ffffff;color:#000000;font-weight:700;" aria-label="发送">↑</button></div>"#,
        escape_html(&inject_title),
        escape_html(vm.draft),
        escape_html(&placeholder),
        render_icon_svg(IconId::VoiceWave, 16, voice_dot),
        alt.act,
        escape_html(alt.title),
        escape_html(alt.title),
        alt.label,
        escape_html(send_title),
    )
}

fn emit_composer_dock_html(vm: ComposerDockViewModel<'_>) -> Result<String, String> {
    let mut out = String::with_capacity(3800);
    out.push_str(r#"<footer class="ha-composer-zone" aria-label="指令输入与四角底栏">"#);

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
                r#"<button type="button" class="group-item" data-slash-cmd="{}"><strong>{}</strong><span style="font-size:11.5px;color:#a0a0a0;">[{}] {}</span></button>"#,
                escape_html(&cmd),
                escape_html(&cmd),
                badge,
                escape_html(&s.description),
            )
        })
        .collect();
    let slash_builtins_html = mux::mux2(
        vm.is_ceo_agent,
        r#"<button type="button" class="group-item" data-slash-cmd="/side"><strong>/side</strong><span style="font-size:11.5px;color:#a0a0a0;">开启 CEO 子规划会话（主会话不受影响）</span></button><button type="button" class="group-item" data-slash-cmd="/new"><strong>/new</strong><span style="font-size:11.5px;color:#a0a0a0;">重置当前 CEO 会话上下文</span></button><button type="button" class="group-item" data-slash-cmd="/compact"><strong>/compact</strong><span style="font-size:11.5px;color:#a0a0a0;">无损压缩历史轮次至 L3 Checkpoint</span></button><button type="button" class="group-item" data-slash-cmd="/clear"><strong>/clear</strong><span style="font-size:11.5px;color:#a0a0a0;">清空当前会话排队队列、已选 MCP、附图与引用锚点</span></button>"#,
        mux::mux2(
            vm.is_multi_session_agent,
            r#"<button type="button" class="group-item" data-slash-cmd="/new"><strong>/new</strong><span style="font-size:11.5px;color:#a0a0a0;">开启新会话（旧会话保留在列表中）</span></button><button type="button" class="group-item" data-slash-cmd="/compact"><strong>/compact</strong><span style="font-size:11.5px;color:#a0a0a0;">无损压缩历史轮次至 L3 Checkpoint</span></button><button type="button" class="group-item" data-slash-cmd="/clear"><strong>/clear</strong><span style="font-size:11.5px;color:#a0a0a0;">清空当前会话排队队列、已选 MCP、附图与引用锚点</span></button>"#,
            r#"<button type="button" class="group-item" data-slash-cmd="/compact"><strong>/compact</strong><span style="font-size:11.5px;color:#a0a0a0;">无损压缩历史轮次至 L3 Checkpoint</span></button><button type="button" class="group-item" data-slash-cmd="/new"><strong>/new</strong><span style="font-size:11.5px;color:#a0a0a0;">开启全新主会话轮次</span></button><button type="button" class="group-item" data-slash-cmd="/clear"><strong>/clear</strong><span style="font-size:11.5px;color:#a0a0a0;">清空排队队列、已选 MCP、附图与引用锚点</span></button>"#,
        ),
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
                r#"<div class="target-ref-pill" style="display:flex;align-items:center;justify-content:space-between;padding:6px 11px;margin-bottom:7px;border-radius:10px;background:#1c1c1c;font-size:12px;color:#ffffff;"><span>{}</span><button type="button" class="text-link-mini" data-ui-act="clear-images">移除附图 ×</button></div>"#,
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
                r#"<div class="queued-steer-bar" style="display:flex;align-items:center;justify-content:space-between;gap:8px;padding:7px 12px;margin-bottom:8px;border-radius:12px;background:#161616;border:1px solid rgba(255,255,255,0.09);font-size:12px;"><span style="min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">{} · 「{}」</span><div style="display:flex;align-items:center;gap:6px;flex-shrink:0;">{bar_btns}</div></div>"#,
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
                r#"<div class="target-ref-pill" style="display:flex;align-items:center;justify-content:space-between;padding:6px 11px;margin-bottom:7px;border-radius:10px;background:#1c1c1c;font-size:12px;color:#ffffff;"><span><strong>[{mode_lbl}]</strong> {}</span><button type="button" class="text-link-mini" data-ui-act="clear-target-ref">取消 ×</button></div>"#,
                escape_html(&tref.title)
            )
        },
        String::new,
    ));

    out.push_str(&mux::mux2_owned(
        vm.scene == PrimaryScene::ImplicitReadonlyDrill,
        emit_composer_drill_lock(&vm),
        emit_composer_input_bar(&vm),
    ));

    let home_active = mux::mux2(vm.scene == PrimaryScene::CeoOriginHome, " is-active", "");
    out.push_str(&format!(
        r#"<nav class="bottom-origin-dock" aria-label="底部三键空间导航" style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-top:8px;padding:2px 4px;"><button type="button" class="origin-dock-btn{home_active}" data-route="nav.home_ceo" title="回到默认主页 CEO">{}<span>CEO 主页</span></button><button type="button" class="scope-whisper-pill" data-route="nav.left_spaces" title="切换项目或会话"><span>{}</span></button><button type="button" class="origin-dock-btn" data-route="nav.bento_hub" title="打开工作台百宝箱">{}<span>面板</span></button></nav></footer>"#,
        render_icon_svg(
            IconId::CeoHome,
            16,
            mux::mux2(
                vm.scene == PrimaryScene::CeoOriginHome,
                DotSemantic::Normal,
                DotSemantic::None,
            )
        ),
        escape_html(&vm.active_scope_label),
        render_icon_svg(IconId::BentoGrid, 16, DotSemantic::None)
    ));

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

#[compile_chips(typed)]
pub fn ui_v2_composer_inject_circuit<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, ComposerSurfaceReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2ComposerInjectCircuit",
        "composer_surface_req",
        "composer_surface_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "composer_surface_req",
                "composer_surface_vm",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "composer_surface_vm",
                "composer_surface_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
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
    let media_tiles = vec![
        BentoTileSpec {
            key: "pick_photo".into(),
            title: "相册与截图直传".into(),
            subtitle: "支持选图或直接粘贴截图".into(),
            icon: IconId::ToolMedia,
            dot: DotSemantic::Normal,
            action_hint: Some("选图 ›".into()),
        },
        BentoTileSpec {
            key: "grant_folder".into(),
            title: "授权工作区目录".into(),
            subtitle: "加入免审批安全边界".into(),
            icon: IconId::ActFolder,
            dot: DotSemantic::None,
            action_hint: Some("管理 ›".into()),
        },
    ];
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
    out.push_str(&render_sec_label_spaced("Provider · 模型", "MC09", 12));
    out.push_str(&render_provider_model_picker_with_pool(
        &store.provider_model,
        &store.provider_pool,
        &store.provider_ui_picker_provider,
        false,
        true,
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::UiV2Action;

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
        assert!(dock.contains("CEO 主页"));

        let drawer = render_composer_inject_drawer_chip(&store);
        assert!(drawer.contains("相册与截图直传"));
        assert!(drawer.contains("按需 MCP 插件选择"));
        assert!(drawer.contains("Queue 排队"));
        assert!(drawer.contains("v2-prov-picker-grid"));
        assert!(drawer.contains("Codex OAuth"));
        assert!(!drawer.contains("3b82f6"));
    }
}
