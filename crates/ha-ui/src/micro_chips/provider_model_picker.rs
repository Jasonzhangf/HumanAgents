//! Tier-1 Shared Micro-Chip `MC09 ProviderModelPickerChip` (`O01 + O02 + MC02`).

// @chip:circuit-pure
//!
//! Inline 2-column `Provider | Model` table picker (1-click immediate save), live quota status,
//! `Auditor` independent model lock indicator, per-project `config.toml` override toggle,
//! `Turbo` mode, and `262K` layered context budget breakdown.

use crate::icons::{DotSemantic, IconId};
use crate::micro_chips::planar_group_list::{render_planar_group_box, PlanarGroupRow};
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use crate::store::ProviderPoolOption;
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::operators::mux;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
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

#[compile_chips(typed)]
pub fn ui_v2_provider_model_picker_chip<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, ProviderModelPickerReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2ProviderModelPickerChip",
        "provider_picker_req",
        "provider_picker_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "provider_picker_req",
                "validated_provider_picker",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "validated_provider_picker",
                "provider_picker_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelViewState {
    pub active_provider: String,
    pub active_model: String,
    pub quota_summary: String,
    pub quota_healthy: bool,
    pub project_override_enabled: bool,
    pub turbo_enabled: bool,
    pub context_used_tokens: u32,
    pub context_limit_tokens: u32,
    pub context_layer_summary: String,
}

impl Default for ProviderModelViewState {
    fn default() -> Self {
        Self {
            active_provider: "Codex OAuth".to_string(),
            active_model: "gpt-5.3-codex".to_string(),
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

pub fn render_provider_model_picker(
    st: &ProviderModelViewState,
    include_auditor_lock_row: bool,
    include_context_budget_card: bool,
) -> String {
    render_provider_model_picker_with_pool(
        st,
        &[],
        "",
        include_auditor_lock_row,
        include_context_budget_card,
    )
}

fn emit_provider_model_picker(
    st: &ProviderModelViewState,
    pool: &[ProviderPoolOption],
    selected_left_provider: &str,
    include_auditor_lock_row: bool,
    include_context_budget_card: bool,
) -> String {
    let enabled: Vec<&ProviderPoolOption> = pool.iter().filter(|p| p.enabled).collect();
    let selected_ok = !selected_left_provider.trim().is_empty()
        && enabled.iter().any(|p| p.id == selected_left_provider);
    let active_left = mux::mux2_lazy(
        selected_ok,
        (),
        |_| selected_left_provider,
        |_| {
            enabled
                .iter()
                .find(|p| p.label == st.active_provider || p.id == st.active_provider)
                .or_else(|| enabled.first())
                .map(|p| p.id.as_str())
                .unwrap_or("")
        },
    );

    let mut left_html = String::from(
        r#"<button type="button" class="v2-pick-row" data-bop="provider::set_session_model"><span>跟随全局默认</span></button>"#,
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

    let mut right_html = String::new();
    let left_entry = enabled.iter().find(|p| p.id == active_left);
    right_html.push_str(&mux::mux_opt_lazy(
        left_entry,
        |left_entry| {
            let mut out = String::new();
            for m in &left_entry.models {
                let is_sel = *m == st.active_model
                    && (left_entry.label == st.active_provider
                        || left_entry.id == st.active_provider);
                let cls = mux::mux2(is_sel, "v2-pick-row is-selected", "v2-pick-row");
                let mark = mux::mux2(is_sel, "<span>✓</span>", "");
                out.push_str(&format!(
                    r#"<button type="button" class="{cls}" data-bop="provider:{}:set_session_model" data-bop-arg1="{}"><span>{}</span>{mark}</button>"#,
                    escape_html(&left_entry.id),
                    escape_html(m),
                    escape_html(m),
                ));
            }
            out.extend(mux::gate_opt(
                left_entry.models.is_empty(),
                format!(
                    r#"<button type="button" class="v2-pick-row" data-bop="provider:{}:set_session_model"><span>使用该 Provider 默认模型</span></button>"#,
                    escape_html(&left_entry.id),
                ),
            ));
            out
        },
        || {
            left_html.push_str(&format!(
                r#"<button type="button" class="v2-pick-row is-active" data-ui-act="cycle-provider"><span>{}</span><span>›</span></button>"#,
                escape_html(&st.active_provider),
            ));
            format!(
                r#"<button type="button" class="v2-pick-row is-selected" data-ui-act="cycle-model"><span>{}</span><span>›</span></button>"#,
                escape_html(&st.active_model),
            )
        },
    ));

    let mut out = format!(
        r#"<div class="v2-prov-picker-card"><div class="v2-prov-picker-summary"><span>{} / <strong>{}</strong></span><span class="v2-pick-meta">{}</span></div><div class="v2-prov-picker-grid"><div class="v2-prov-picker-col" role="listbox" aria-label="Provider">{left_html}</div><div class="v2-prov-picker-col" role="listbox" aria-label="Model">{right_html}</div></div></div>"#,
        escape_html(&st.active_provider),
        escape_html(&st.active_model),
        escape_html(&st.quota_summary),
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
            mux::mux2(st.project_override_enabled, "已启用", "跟随全局").to_string(),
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
        let html = render_provider_model_picker(&st, true, true);
        assert!(html.contains("v2-prov-picker-grid"));
        assert!(html.contains("Codex OAuth"));
        assert!(html.contains("gpt-5.3-codex"));
        assert!(html.contains("独立审计槽位（锁定）"));
        assert!(html.contains("14% · 36.8K / 262K"));
    }
}
