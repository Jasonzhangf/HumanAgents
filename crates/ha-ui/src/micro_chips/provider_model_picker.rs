//! Tier-1 Shared Micro-Chip `MC09 ProviderModelPickerChip` (`O01 + O02 + MC02`).
//!
//! Two-step `Provider -> Model` selector, live OAuth/subscription quota status, `Auditor`
//! independent model lock indicator, per-project `config.toml` override toggle, `Turbo` mode,
//! and `262K` layered context budget breakdown.
//! Shared across:
//! 1. Bottom-Left (`+`) Multimodal & Model Injection Drawer (`C4`),
//! 2. Layer-2 Remote Server Provider & Role Routing Settings (`C7`).

use crate::icons::{DotSemantic, IconId};
use crate::micro_chips::planar_group_list::{render_planar_group_box, PlanarGroupRow};
use crate::ops::{
    ui_l0_dom_projection, ui_l0_view_guard, UiL0DomProjection, UiL0ViewGuard, UiV2ChipPolicyTable,
    UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

#[derive(Clone, Copy)]
pub struct ProviderModelPickerReq<'a> {
    pub state: &'a ProviderModelViewState,
    pub include_auditor_lock_row: bool,
    pub include_context_budget_card: bool,
}
#[derive(Clone, Copy)]
pub struct ValidatedProviderModelPickerReq<'a> {
    state: &'a ProviderModelViewState,
    include_auditor_lock_row: bool,
    include_context_budget_card: bool,
}

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for ProviderModelPickerReq<'a> {
    type Output = ValidatedProviderModelPickerReq<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        Ok(ValidatedProviderModelPickerReq {
            state: req.state,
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
use serde::{Deserialize, Serialize};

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

/// Renders the shared 2-step Provider -> Model picker + quota + project override + context budget cards.
pub fn render_provider_model_picker(
    st: &ProviderModelViewState,
    include_auditor_lock_row: bool,
    include_context_budget_card: bool,
) -> String {
    ui_v2_provider_model_picker_chip()
        .run(
            &UI_V2_CHIP_POLICY_TABLE,
            ProviderModelPickerReq {
                state: st,
                include_auditor_lock_row,
                include_context_budget_card,
            },
        )
        .unwrap_or_default()
}

fn emit_provider_model_picker(
    st: &ProviderModelViewState,
    include_auditor_lock_row: bool,
    include_context_budget_card: bool,
) -> String {
    let quota_dot = if st.quota_healthy {
        DotSemantic::Normal
    } else {
        DotSemantic::Abnormal
    };
    let mut rows = vec![
        PlanarGroupRow::interactive(
            Some((IconId::SysProvider, DotSemantic::Normal)),
            "执行 Provider（两步式选择）",
            None,
            format!("{} ›", st.active_provider),
            "data-ui-act",
            "cycle-provider",
        ),
        PlanarGroupRow::interactive(
            None,
            "执行模型",
            None,
            format!("{} ›", st.active_model),
            "data-ui-act",
            "cycle-model",
        ),
        PlanarGroupRow::static_kv("订阅额度实时探活", st.quota_summary.clone(), quota_dot),
    ];

    if include_auditor_lock_row {
        rows.push(PlanarGroupRow::static_kv(
            "深度审计 Auditor（强隔离固定）",
            "独立审计槽位（锁定）",
            DotSemantic::Normal,
        ));
    }

    rows.push(PlanarGroupRow {
        leading_icon: None,
        title: "项目独立 Provider 覆盖 (config.toml)".to_string(),
        subtitle: None,
        trailing_text: Some(
            if st.project_override_enabled {
                "已启用独立配置"
            } else {
                "跟随全局路由"
            }
            .to_string(),
        ),
        trailing_dot: if st.project_override_enabled {
            DotSemantic::Normal
        } else {
            DotSemantic::None
        },
        action_attr: Some(("data-ui-act".into(), "toggle-proj-override".into())),
        highlighted: false,
    });

    rows.push(PlanarGroupRow {
        leading_icon: None,
        title: "Turbo 极速执行模式".to_string(),
        subtitle: None,
        trailing_text: Some(if st.turbo_enabled { "已开启" } else { "已关闭" }.to_string()),
        trailing_dot: if st.turbo_enabled {
            DotSemantic::Normal
        } else {
            DotSemantic::None
        },
        action_attr: Some(("data-ui-act".into(), "toggle-turbo".into())),
        highlighted: false,
    });

    let mut out = render_planar_group_box(&rows);
    if include_context_budget_card {
        let pct = if st.context_limit_tokens == 0 {
            0
        } else {
            (u64::from(st.context_used_tokens) * 100 / u64::from(st.context_limit_tokens)).min(100)
        };
        let used_tenths = u64::from(st.context_used_tokens) / 100;
        let limit_k = st.context_limit_tokens / 1000;
        let ctx_dot = if pct >= 85 {
            DotSemantic::Abnormal
        } else {
            DotSemantic::Normal
        };
        let ctx_rows = vec![
            PlanarGroupRow::static_kv(
                format!("上下文窗口占用（实测 {limit_k}K）"),
                format!(
                    "{pct}% · {}.{}K / {limit_k}K",
                    used_tenths / 10,
                    used_tenths % 10
                ),
                ctx_dot,
            ),
            PlanarGroupRow::static_kv(
                format!("分层明细：{}", st.context_layer_summary),
                "",
                DotSemantic::None,
            ),
        ];
        out.push_str(&render_planar_group_box(&ctx_rows));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_two_step_picker_auditor_lock_and_262k_context_budget() {
        let st = ProviderModelViewState::default();
        let html = render_provider_model_picker(&st, true, true);
        assert!(html.contains("Codex OAuth ›"));
        assert!(html.contains("gpt-5.3-codex ›"));
        assert!(html.contains("独立审计槽位（锁定）"));
        assert!(html.contains("14% · 36.8K / 262K"));
    }
}
