//! Tier-1 Shared Micro-Chip `MC09 ProviderModelPickerChip` (`O01 + O02 + MC02`).

// @chip:circuit-pure
//!
//! Inline 2-column `Provider | Model` table picker (1-click immediate save), live quota status,
//! `Auditor` independent model lock indicator, per-project `config.toml` override toggle,
//! `Turbo` mode, and `262K` layered context budget breakdown.

use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use crate::icons::{DotSemantic, IconId};
use crate::micro_chips::planar_group_list::{render_planar_group_box, PlanarGroupRow};
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use crate::store::ProviderPoolOption;
use pipeline_runtime::operators::mux;
use pipeline_runtime::ontology::{CompositeChip, Effect};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy)]
pub struct ProviderModelPickerReq<'a> {
    pub state: &'a ProviderModelViewState,
    pub pool: &'a [ProviderPoolOption],
    pub selected_left_provider: &'a str,
    pub include_auditor_lock_row: bool,
    pub include_context_budget_card: bool,
}
#[derive(Clone, Copy)]
pub struct ValidatedProviderModelPickerReq<'a> {
    state: &'a ProviderModelViewState,
    pool: &'a [ProviderPoolOption],
    selected_left_provider: &'a str,
    include_auditor_lock_row: bool,
    include_context_budget_card: bool,
}

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for ProviderModelPickerReq<'a> {
    type Output = ValidatedProviderModelPickerReq<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        Ok(ValidatedProviderModelPickerReq {
            state: req.state,
            pool: req.pool,
            selected_left_provider: req.selected_left_provider,
            include_auditor_lock_row: req.include_auditor_lock_row,
            include_context_budget_card: req.include_context_budget_card,
        })
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for ValidatedProviderModelPickerReq<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<String, String> {
        Ok(emit_provider_model_picker(
            req.state,
            req.pool,
            req.selected_left_provider,
            req.include_auditor_lock_row,
            req.include_context_budget_card,
        ))
    }
}

pub const CHIP_CHAIN_UI_V2_PROVIDER_MODEL_PICKER_CHIP: ChipChainSpec<2> = ChipChainSpec::new(
    "UiV2ProviderModelPickerChip",
    "provider_picker_req",
    "provider_picker_html",
    [
        ChipStepSpec::new("ui_l0_view_guard", "provider_picker_req", "validated_provider_picker", Effect::Pure),
        ChipStepSpec::new("ui_l0_dom_projection", "validated_provider_picker", "provider_picker_html", Effect::Pure),
    ],
);

pub fn ui_v2_provider_model_picker_chip<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, ProviderModelPickerReq<'a>, String> {
    Chain2::new(
        &CHIP_CHAIN_UI_V2_PROVIDER_MODEL_PICKER_CHIP,
        ui_l0_view_guard,
        ui_l0_dom_projection,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct V2EffortDisplayRule {
    pub key: &'static str,
    pub short_label: &'static str,
    pub full_label: &'static str,
}

// @table:decisions object=UiV2EffortDisplay kind=effort_display module=provider_model_picker
pub const V2_EFFORT_DISPLAY_TABLE: &[V2EffortDisplayRule] = &[
    V2EffortDisplayRule { key: "", short_label: "默认", full_label: "跟随默认" },
    V2EffortDisplayRule { key: "off", short_label: "关", full_label: "关闭思考 (off)" },
    V2EffortDisplayRule { key: "minimal", short_label: "极低", full_label: "极低 (minimal)" },
    V2EffortDisplayRule { key: "low", short_label: "低", full_label: "低 (low)" },
    V2EffortDisplayRule { key: "medium", short_label: "中", full_label: "中 (medium)" },
    V2EffortDisplayRule { key: "high", short_label: "高", full_label: "高 (high)" },
    V2EffortDisplayRule { key: "xhigh", short_label: "超高", full_label: "超高 (xhigh)" },
    V2EffortDisplayRule { key: "max", short_label: "最高", full_label: "最高 (max)" },
];

#[derive(Debug, Clone, Copy)]
pub struct V2ModelEffortProfileRule {
    pub id: &'static str,
    pub label: &'static str,
    pub model_contains_any: &'static [&'static str],
    pub protocol_eq: Option<&'static str>,
    pub options: &'static [(&'static str, &'static str)],
}

const EFFORT_OPTS_RESPONSES_XHIGH: &[(&str, &str)] = &[
    ("", "默认"),
    ("off", "关闭"),
    ("minimal", "极低"),
    ("low", "低"),
    ("medium", "中"),
    ("high", "高"),
    ("xhigh", "超高"),
];

const EFFORT_OPTS_RESPONSES_GPT5_STD: &[(&str, &str)] = &[
    ("", "默认"),
    ("off", "关闭"),
    ("minimal", "极低"),
    ("low", "低"),
    ("medium", "中"),
    ("high", "高"),
];

const EFFORT_OPTS_STANDARD_FOUR: &[(&str, &str)] = &[
    ("", "默认"),
    ("off", "关闭"),
    ("low", "低"),
    ("medium", "中"),
    ("high", "高"),
];

const EFFORT_OPTS_ANTHROPIC: &[(&str, &str)] = &[
    ("", "默认"),
    ("off", "关闭"),
    ("low", "低"),
    ("medium", "中"),
    ("high", "高"),
    ("max", "最高"),
];

const EFFORT_OPTS_GENERAL: &[(&str, &str)] = &[
    ("", "默认"),
    ("off", "关闭"),
    ("low", "低"),
    ("medium", "中"),
    ("high", "高"),
    ("xhigh", "超高"),
];

// @table:decisions object=UiV2ModelEffortProfile kind=model_effort_profile module=provider_model_picker
pub const V2_MODEL_EFFORT_PROFILE_TABLE: &[V2ModelEffortProfileRule] = &[
    V2ModelEffortProfileRule {
        id: "responses_xhigh",
        label: "Responses 扩展档",
        model_contains_any: &["codex", "gpt-6", "gpt-5.2", "gpt-5.3", "gpt-5.4", "gpt-5.5", "gpt-5.6"],
        protocol_eq: None,
        options: EFFORT_OPTS_RESPONSES_XHIGH,
    },
    V2ModelEffortProfileRule {
        id: "responses_gpt5_std",
        label: "Responses 标准档",
        model_contains_any: &["gpt-5.1", "gpt-5.0", "gpt-5-", "gpt-5"],
        protocol_eq: None,
        options: EFFORT_OPTS_RESPONSES_GPT5_STD,
    },
    V2ModelEffortProfileRule {
        id: "responses_o_series",
        label: "o 系列推理档",
        model_contains_any: &["o1", "o3", "o4"],
        protocol_eq: None,
        options: EFFORT_OPTS_STANDARD_FOUR,
    },
    V2ModelEffortProfileRule {
        id: "deepseek",
        label: "DeepSeek 思考档",
        model_contains_any: &["deepseek"],
        protocol_eq: None,
        options: EFFORT_OPTS_STANDARD_FOUR,
    },
    V2ModelEffortProfileRule {
        id: "anthropic_claude",
        label: "Claude 思考档",
        model_contains_any: &["claude"],
        protocol_eq: Some("anthropic"),
        options: EFFORT_OPTS_ANTHROPIC,
    },
    V2ModelEffortProfileRule {
        id: "default_general",
        label: "通用思考档",
        model_contains_any: &[],
        protocol_eq: None,
        options: EFFORT_OPTS_GENERAL,
    },
];

pub fn resolve_v2_effort_display(key: &str) -> &'static V2EffortDisplayRule {
    let norm = key.trim().to_ascii_lowercase();
    let canonical = mux::priority_mux(
        [
            (norm == "none" || norm == "disabled", "off"),
            (norm == "min", "minimal"),
            (norm == "med", "medium"),
            (norm == "extra_high" || norm == "extra-high", "xhigh"),
        ],
        norm.as_str(),
    );
    appsdk_table_engine::find_rule(V2_EFFORT_DISPLAY_TABLE, |r| r.key == canonical)
        .ok()
        .flatten()
        .unwrap_or(&V2_EFFORT_DISPLAY_TABLE[0])
}

pub fn resolve_v2_model_effort_profile(
    model: &str,
    protocol: &str,
) -> &'static V2ModelEffortProfileRule {
    let model_l = model.trim().to_ascii_lowercase();
    let proto_l = protocol.trim().to_ascii_lowercase();
    let matches_row = |row: &V2ModelEffortProfileRule| {
        let model_hit = row
            .model_contains_any
            .iter()
            .any(|pat| !pat.is_empty() && model_l.contains(pat));
        let proto_hit = row
            .protocol_eq
            .map(|p| proto_l == p)
            .unwrap_or(false);
        let is_fallback = row.model_contains_any.is_empty() && row.protocol_eq.is_none();
        model_hit || proto_hit || is_fallback
    };
    let stride = std::mem::size_of::<V2ModelEffortProfileRule>();
    let base = V2_MODEL_EFFORT_PROFILE_TABLE.as_ptr() as usize;
    let selected = appsdk_table_engine::decide(
        V2_MODEL_EFFORT_PROFILE_TABLE,
        appsdk_table_engine::Mode::Ordered,
        matches_row,
        |row| {
            let idx = ((row as *const V2ModelEffortProfileRule as usize) - base) / stride.max(1);
            Ok(idx)
        },
    )
    .ok()
    .and_then(|mut v| {
        v.truncate(1);
        v.pop()
    })
    .and_then(|idx| V2_MODEL_EFFORT_PROFILE_TABLE.get(idx));
    selected.unwrap_or(&V2_MODEL_EFFORT_PROFILE_TABLE[V2_MODEL_EFFORT_PROFILE_TABLE.len() - 1])
}

pub fn render_effort_pills_html_for_op(
    op_name: &str,
    active_effort: &str,
    effective_effort: &str,
    model: &str,
    protocol: &str,
) -> String {
    let profile = resolve_v2_model_effort_profile(model, protocol);
    let clean_active = active_effort.trim().to_ascii_lowercase();
    let clean_eff = effective_effort.trim().to_ascii_lowercase();
    let op_esc = escape_html(op_name);
    let mut pills = String::new();
    for &(key, label) in profile.options {
        let is_sel = clean_active == key;
        let cls = mux::mux2(is_sel, "v2-scope-pill is-active", "v2-scope-pill");
        let aria_pressed = mux::mux2(is_sel, "true", "false");
        let display = mux::mux2_owned(
            key.is_empty() && !clean_eff.is_empty(),
            format!("{label} ({})", resolve_v2_effort_display(&clean_eff).short_label),
            label.to_string(),
        );
        pills.push_str(&format!(
            r#"<button type="button" class="{cls}" aria-pressed="{aria_pressed}" data-bop="{op_esc}" data-bop-arg1="{}">{}</button>"#,
            escape_html(key),
            escape_html(&display),
        ));
    }
    pills
}

pub fn render_effort_pills_html(
    active_effort: &str,
    effective_effort: &str,
    model: &str,
    protocol: &str,
) -> String {
    render_effort_pills_html_for_op(
        "provider::set_session_effort",
        active_effort,
        effective_effort,
        model,
        protocol,
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelViewState {
    pub active_provider: String,
    pub active_model: String,
    #[serde(default)]
    pub active_effort: String,
    #[serde(default)]
    pub effective_effort: String,
    #[serde(default = "default_true_flag")]
    pub worker_follows_manager: bool,
    #[serde(default)]
    pub worker_provider: String,
    #[serde(default)]
    pub worker_model: String,
    #[serde(default)]
    pub worker_effort: String,
    #[serde(default)]
    pub effective_worker_effort: String,
    #[serde(default)]
    pub active_scope_label: String,
    #[serde(default)]
    pub picker_target_worker: bool,
    #[serde(default)]
    pub active_protocol: String,
    pub quota_summary: String,
    pub quota_healthy: bool,
    pub project_override_enabled: bool,
    pub turbo_enabled: bool,
    pub context_used_tokens: u32,
    pub context_limit_tokens: u32,
    pub context_layer_summary: String,
}

fn default_true_flag() -> bool {
    true
}

impl Default for ProviderModelViewState {
    fn default() -> Self {
        Self {
            active_provider: "Codex OAuth".to_string(),
            active_model: "gpt-5.3-codex".to_string(),
            active_effort: String::new(),
            effective_effort: "high".to_string(),
            worker_follows_manager: true,
            worker_provider: String::new(),
            worker_model: String::new(),
            worker_effort: String::new(),
            effective_worker_effort: "medium".to_string(),
            active_scope_label: "交互 Agent".to_string(),
            picker_target_worker: false,
            active_protocol: "codex_responses".to_string(),
            quota_summary: "PLUS · 周剩 82%".to_string(),
            quota_healthy: true,
            project_override_enabled: true,
            turbo_enabled: true,
            context_used_tokens: 36_800,
            context_limit_tokens: 262_144,
            context_layer_summary: "系统 2.1K · 热工具 1.6K · Checkpoints 8.4K · 当前轮 24.7K"
                .to_string(),
        }
    }
}

/// Renders the shared 2-column `Provider | Model` table picker + quota + context budget cards.
pub fn render_provider_model_picker_with_pool(
    st: &ProviderModelViewState,
    pool: &[ProviderPoolOption],
    selected_left_provider: &str,
    include_auditor_lock_row: bool,
    include_context_budget_card: bool,
) -> String {
    ui_v2_provider_model_picker_chip()
        .run(
            &UI_V2_CHIP_POLICY_TABLE,
            ProviderModelPickerReq {
                state: st,
                pool,
                selected_left_provider,
                include_auditor_lock_row,
                include_context_budget_card,
            },
        )
        .unwrap_or_default()
}

fn emit_provider_model_picker(
    st: &ProviderModelViewState,
    pool: &[ProviderPoolOption],
    selected_left_provider: &str,
    include_auditor_lock_row: bool,
    include_context_budget_card: bool,
) -> String {
    let target_worker = st.picker_target_worker;
    let enabled: Vec<&ProviderPoolOption> = pool.iter().filter(|p| p.enabled).collect();
    let current_prov = mux::mux2(
        target_worker && !st.worker_follows_manager && !st.worker_provider.trim().is_empty(),
        st.worker_provider.as_str(),
        st.active_provider.as_str(),
    );
    let current_model = mux::mux2(
        target_worker && !st.worker_follows_manager && !st.worker_model.trim().is_empty(),
        st.worker_model.as_str(),
        st.active_model.as_str(),
    );
    let selected_ok = !selected_left_provider.trim().is_empty()
        && enabled.iter().any(|p| p.id == selected_left_provider);
    let active_left = mux::mux2_lazy(
        selected_ok,
        (),
        |_| selected_left_provider,
        |_| {
            enabled
                .iter()
                .find(|p| p.label == current_prov || p.id == current_prov)
                .or_else(|| enabled.first())
                .map(|p| p.id.as_str())
                .unwrap_or("")
        },
    );

    let mut left_html = mux::mux2_lazy(
        target_worker,
        (),
        |_| {
            let sel_cls = mux::mux2(
                st.worker_follows_manager,
                "v2-pick-row is-selected",
                "v2-pick-row",
            );
            let mark = mux::mux2(st.worker_follows_manager, "<span>✓</span>", "");
            format!(
                r#"<button type="button" class="{sel_cls}" data-bop="provider::follow_manager_worker_model"><span>跟随主模型（一起变）</span>{mark}</button>"#
            )
        },
        |_| {
            String::from(
                r#"<button type="button" class="v2-pick-row" data-bop="provider::set_session_model"><span>跟随全局默认</span></button>"#,
            )
        },
    );
    for p in &enabled {
        let is_active = p.id == active_left;
        let cls = mux::mux2(is_active, "v2-pick-row is-active", "v2-pick-row");
        left_html.push_str(&format!(
            r#"<button type="button" class="{cls}" data-bop="provider_ui:{}:select_picker_provider"><span>{}</span><span class="v2-pick-meta">{}</span></button>"#,
            escape_html(&p.id),
            escape_html(&p.id),
            p.models.len(),
        ));
    }

    let model_op = mux::mux2(target_worker, "set_worker_model", "set_session_model");
    let mut right_html = String::new();
    let left_entry = enabled.iter().find(|p| p.id == active_left);
    right_html.push_str(&mux::mux_opt_lazy(
        left_entry,
        |left_entry| {
            let mut out = String::new();
            for m in &left_entry.models {
                let is_sel = (!target_worker || !st.worker_follows_manager)
                    && *m == current_model
                    && (left_entry.label == current_prov || left_entry.id == current_prov);
                let cls = mux::mux2(is_sel, "v2-pick-row is-selected", "v2-pick-row");
                let mark = mux::mux2(is_sel, "<span>✓</span>", "");
                out.push_str(&format!(
                    r#"<button type="button" class="{cls}" data-bop="provider:{}:{model_op}" data-bop-arg1="{}"><span>{}</span>{mark}</button>"#,
                    escape_html(&left_entry.id),
                    escape_html(m),
                    escape_html(m),
                ));
            }
            out.extend(mux::gate_opt(
                left_entry.models.is_empty(),
                format!(
                    r#"<button type="button" class="v2-pick-row" data-bop="provider:{}:{model_op}"><span>使用该 Provider 默认模型</span></button>"#,
                    escape_html(&left_entry.id),
                ),
            ));
            out
        },
        || {
            left_html.push_str(&format!(
                r#"<button type="button" class="v2-pick-row is-active" data-ui-act="cycle-provider"><span>{}</span><span>›</span></button>"#,
                escape_html(current_prov),
            ));
            format!(
                r#"<button type="button" class="v2-pick-row is-selected" data-ui-act="cycle-model"><span>{}</span><span>›</span></button>"#,
                escape_html(current_model),
            )
        },
    ));

    let scope_lbl = mux::mux2(
        st.active_scope_label.trim().is_empty(),
        "当前会话",
        st.active_scope_label.trim(),
    );
    let mgr_tab_cls = mux::mux2(!target_worker, "v2-prov-target-tab is-active", "v2-prov-target-tab");
    let wrk_tab_cls = mux::mux2(target_worker, "v2-prov-target-tab is-active", "v2-prov-target-tab");
    let wrk_tab_lbl = mux::mux2(
        st.worker_follows_manager,
        "Worker 模型 · 跟随主模型",
        "Worker 模型 · 固定",
    );
    let summary_html = mux::mux2_lazy(
        target_worker,
        (),
        |_| {
            mux::mux2_lazy(
                st.worker_follows_manager,
                (),
                |_| {
                    format!(
                        r#"<span>Worker 模型 · <strong>跟随主模型</strong></span><span class="v2-pick-meta">{}</span>"#,
                        escape_html(&st.active_model),
                    )
                },
                |_| {
                    format!(
                        r#"<span>Worker 固定 · {} / <strong>{}</strong></span><span class="v2-pick-meta">不随主模型切换</span>"#,
                        escape_html(&st.worker_provider),
                        escape_html(&st.worker_model),
                    )
                },
            )
        },
        |_| {
            let link_note = mux::mux2_owned(
                st.worker_follows_manager,
                "Worker 联动：跟随主模型（一起变）".to_string(),
                format!("Worker 联动：固定模型 {}", st.worker_model),
            );
            format!(
                r#"<span>{} / <strong>{}</strong></span><span class="v2-pick-meta">{} · {}</span>"#,
                escape_html(&st.active_provider),
                escape_html(&st.active_model),
                escape_html(&st.quota_summary),
                escape_html(&link_note),
            )
        },
    );

    let eff_profile = resolve_v2_model_effort_profile(&st.active_model, &st.active_protocol);
    let eff_pills = render_effort_pills_html(
        &st.active_effort,
        &st.effective_effort,
        &st.active_model,
        &st.active_protocol,
    );
    let worker_eff_fallback = mux::mux2(
        st.effective_worker_effort.trim().is_empty(),
        "medium",
        st.effective_worker_effort.trim(),
    );
    let worker_eff_pills = render_effort_pills_html_for_op(
        "provider::set_worker_effort",
        &st.worker_effort,
        worker_eff_fallback,
        &st.active_model,
        &st.active_protocol,
    );
    let mut out = format!(
        r#"<div class="v2-prov-picker-card"><div class="v2-prov-target-tabs" role="tablist" aria-label="模型配置对象"><button type="button" role="tab" aria-selected="{}" class="{mgr_tab_cls}" data-bop="provider_ui:manager:select_picker_target">主模型 · {}</button><button type="button" role="tab" aria-selected="{}" class="{wrk_tab_cls}" data-bop="provider_ui:worker:select_picker_target">{wrk_tab_lbl}</button></div><div class="v2-prov-picker-summary">{summary_html}</div><div class="v2-prov-picker-grid"><div class="v2-prov-picker-col" role="listbox" aria-label="Provider">{left_html}</div><div class="v2-prov-picker-col" role="listbox" aria-label="Model">{right_html}</div></div><div class="v2-prov-effort-strip"><div class="v2-prov-effort-head"><span>编排者思考深度</span><span class="v2-pick-meta">{}</span></div><div class="v2-prov-effort-row">{eff_pills}</div><div class="v2-prov-effort-divider"><div class="v2-prov-effort-head"><span>Spawn Worker 思考深度</span><span class="v2-pick-meta">默认中 · medium</span></div><div class="v2-prov-effort-row">{worker_eff_pills}</div></div></div></div>"#,
        mux::mux2(!target_worker, "true", "false"),
        escape_html(scope_lbl),
        mux::mux2(target_worker, "true", "false"),
        escape_html(eff_profile.label),
    );

    let mut rows = Vec::new();
    rows.extend(mux::gate_opt(
        include_auditor_lock_row,
        PlanarGroupRow::static_kv(
            "深度审计 Auditor（强隔离固定）",
            "独立审计槽位（锁定）",
            DotSemantic::Normal,
        ),
    ));
    rows.push(PlanarGroupRow {
        leading_icon: Some((
            IconId::SysProvider,
            mux::mux2(
                st.project_override_enabled,
                DotSemantic::Normal,
                DotSemantic::None,
            ),
        )),
        title: "项目独立覆盖".to_string(),
        subtitle: None,
        trailing_text: Some(
            mux::mux2(
                st.project_override_enabled,
                "已覆盖 · 点此恢复全局",
                "跟随全局 · 选模型即覆盖",
            )
            .to_string(),
        ),
        trailing_dot: mux::mux2(
            st.project_override_enabled,
            DotSemantic::Normal,
            DotSemantic::None,
        ),
        action_attr: Some(("data-ui-act".into(), "toggle-proj-override".into())),
        highlighted: false,
    });
    rows.push(PlanarGroupRow {
        leading_icon: None,
        title: "Turbo".to_string(),
        subtitle: None,
        trailing_text: Some(mux::mux2(st.turbo_enabled, "开", "关").to_string()),
        trailing_dot: mux::mux2(st.turbo_enabled, DotSemantic::Normal, DotSemantic::None),
        action_attr: Some(("data-ui-act".into(), "toggle-turbo".into())),
        highlighted: false,
    });
    out.push_str(&render_planar_group_box(&rows));

    out.push_str(&mux::mux2_lazy(
        include_context_budget_card,
        st,
        |st| {
            let pct = mux::mux2_lazy(
                st.context_limit_tokens == 0,
                (),
                |_| 0u64,
                |_| {
                    (u64::from(st.context_used_tokens) * 100
                        / u64::from(st.context_limit_tokens))
                        .min(100)
                },
            );
            let used_tenths = u64::from(st.context_used_tokens) / 100;
            let limit_k = st.context_limit_tokens / 1000;
            let ctx_dot = mux::mux2(
                pct >= 85,
                DotSemantic::Abnormal,
                DotSemantic::Normal,
            );
            let ctx_rows = vec![PlanarGroupRow::static_kv(
                format!("上下文窗口（{limit_k}K）"),
                format!(
                    "{pct}% · {}.{}K / {limit_k}K",
                    used_tenths / 10,
                    used_tenths % 10
                ),
                ctx_dot,
            )];
            render_planar_group_box(&ctx_rows)
        },
        |_| String::new(),
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_two_column_picker_auditor_lock_and_262k_context_budget() {
        let st = ProviderModelViewState::default();
        let html = render_provider_model_picker_with_pool(&st, &[], "", true, true);
        assert!(html.contains("v2-prov-picker-grid"));
        assert!(html.contains("Codex OAuth"));
        assert!(html.contains("gpt-5.3-codex"));
        assert!(html.contains("独立审计槽位（锁定）"));
        assert!(html.contains("14% · 36.8K / 262K"));
        assert!(html.contains("v2-prov-effort-strip"));
        assert!(html.contains("Responses 扩展档"));
    }

    #[test]
    fn model_effort_profile_adapts_for_deepseek_responses_and_claude() {
        let ds = resolve_v2_model_effort_profile(
            "omlx.DeepSeek-V4.1-Flash-1214-abliterated-oQ4e-ngram-mtp",
            "responses",
        );
        assert_eq!(ds.id, "deepseek");
        let ds_keys: Vec<&str> = ds.options.iter().map(|(k, _)| *k).collect();
        assert_eq!(ds_keys, vec!["", "off", "low", "medium", "high"]);

        let gpt54 = resolve_v2_model_effort_profile("gpt-5.4", "responses");
        assert_eq!(gpt54.id, "responses_xhigh");
        assert_eq!(
            gpt54.options.iter().map(|(k, _)| *k).collect::<Vec<_>>(),
            vec!["", "off", "minimal", "low", "medium", "high", "xhigh"]
        );

        let gpt51 = resolve_v2_model_effort_profile("gpt-5.1", "responses");
        assert_eq!(gpt51.id, "responses_gpt5_std");
        assert_eq!(
            gpt51.options.iter().map(|(k, _)| *k).collect::<Vec<_>>(),
            vec!["", "off", "minimal", "low", "medium", "high"]
        );

        let o3 = resolve_v2_model_effort_profile("o3", "responses");
        assert_eq!(o3.id, "responses_o_series");
        assert_eq!(
            o3.options.iter().map(|(k, _)| *k).collect::<Vec<_>>(),
            vec!["", "off", "low", "medium", "high"]
        );

        let claude = resolve_v2_model_effort_profile("claude-sonnet-4", "anthropic");
        assert_eq!(claude.id, "anthropic_claude");
        assert_eq!(
            claude.options.iter().map(|(k, _)| *k).collect::<Vec<_>>(),
            vec!["", "off", "low", "medium", "high", "max"]
        );
    }
}
