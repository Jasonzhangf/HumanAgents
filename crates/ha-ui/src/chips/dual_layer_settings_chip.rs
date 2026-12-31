//! Tier-2 Composite Surface Chip `C7 DualLayerSettingsChip`
//! (`O12 UiCircuit2 + MC01..MC03 + MC09 + MC10 + MC11`).
//!
//! Renders the permanent Top-Right (`⚙`) Global System Settings Drawer strictly split into 2 layers:
//! 1. `1. App 端 · 连接与账号` (`SettingsLayer::ClientConnectionAndAccount`)
//! 2. `2. 远端 · 服务器与 Provider` (`SettingsLayer::RemoteServerAndProviders`):
//!    - `providers`: Live Provider Pool + CRUD + 32k `maxTokens` + Model Discovery + OAuth + Role Routing (`disabled` / `on_failure`)
//!    - `mcp`: Full MCP server pool CRUD, probe, enable/disable & external candidate 1-click import (`MC11`)
//!    - `channels`: `0600` QQ Bot gateway + Pairing Code generator + ZTerm `/acp` proxy
//!    - `safety`: macOS TCC + Workspace write fence + Local Machine Password Security Vault (`0600`)
//!    - `ota`: Non-violent Staged OTA status + LKG dual-backup rollback

// @chip:circuit-pure

use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::{
    render_chip_btn, render_dot_label, render_empty_group_notice,
    render_endpoint_account_chip_with_bootstrap, render_entity_action_card,
    render_mcp_picker_chip, render_planar_group_box, render_sec_label, render_sec_label_spaced,
    ChipBtn, EntityCardSpec, PlanarGroupRow, TabOption,
};
use crate::ops::{
    escape_html, is_android_local_host_mode, is_remote_ui_only_client, is_storage_bridge_client,
    lookup_remote_auth_issue_meta, supports_client_app_ota, ui_l0_dom_projection, ui_l0_view_guard,
    ClientPlatform, ConnProfileKind, SettingsLayer, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use crate::store::{
    MobileDeviceSecurityMode, ProjectProviderOverrideState, RoleRoutingSlot, UiV2AppStore,
    ZTermAuthMode,
};
use ha_types::circuit_ops::{on_some, when};
use pipeline_runtime::ontology::{CompositeChip, Effect};
use pipeline_runtime::operators::mux;
use std::collections::BTreeMap;

fn is_connected_to_local_android(store: &UiV2AppStore) -> bool {
    is_android_local_host_mode(&store.bootstrap)
        && (store.conn.profile == ConnProfileKind::Localhost
            || store
                .hosts
                .iter()
                .find(|h| h.host_id == store.conn.connected_host_id)
                .is_some_and(|h| h.is_self))
}

#[derive(Debug, Clone, Copy)]
pub struct V2ProviderRoleRule {
    pub key: &'static str,
    pub label: &'static str,
    pub is_primary: bool,
    pub default_effort: &'static str,
    pub built_in_effort: &'static str,
    pub legacy_fallback_key: Option<&'static str>,
}

// @table:decisions object=UiV2ProviderSubTab kind=provider_sub_tab module=dual_layer_settings_chip
pub const V2_PROVIDER_SUB_TAB_TABLE: &[TabOption<'static>] = &[
    TabOption { key: "pool", label: "Provider 连接池" },
    TabOption { key: "routing", label: "角色路由" },
];

// @table:decisions object=UiV2ProviderRole kind=provider_role_slot module=dual_layer_settings_chip
pub const V2_PROVIDER_ROLE_TABLE: &[V2ProviderRoleRule] = &[
    V2ProviderRoleRule { key: "explicit", label: "交互 Agent", is_primary: true, default_effort: "high", built_in_effort: "high", legacy_fallback_key: None },
    V2ProviderRoleRule { key: "implicit", label: "后台编排", is_primary: true, default_effort: "high", built_in_effort: "high", legacy_fallback_key: None },
    V2ProviderRoleRule { key: "worker", label: "Worker", is_primary: true, default_effort: "medium", built_in_effort: "medium", legacy_fallback_key: None },
    V2ProviderRoleRule { key: "task_review", label: "任务审查", is_primary: true, default_effort: "medium", built_in_effort: "medium", legacy_fallback_key: Some("reviewer") },
    V2ProviderRoleRule { key: "auditor", label: "深度审计", is_primary: true, default_effort: "medium", built_in_effort: "medium", legacy_fallback_key: None },
    V2ProviderRoleRule { key: "tech_master", label: "技术大师", is_primary: true, default_effort: "high", built_in_effort: "high", legacy_fallback_key: None },
    V2ProviderRoleRule { key: "tech_master_worker", label: "技术大师 Worker", is_primary: true, default_effort: "medium", built_in_effort: "medium", legacy_fallback_key: None },
    V2ProviderRoleRule { key: "memory_review", label: "记忆审查", is_primary: false, default_effort: "medium", built_in_effort: "medium", legacy_fallback_key: Some("reviewer") },
    V2ProviderRoleRule { key: "patrol", label: "巡检", is_primary: false, default_effort: "默认", built_in_effort: "", legacy_fallback_key: None },
    V2ProviderRoleRule { key: "image_gen", label: "生图", is_primary: false, default_effort: "默认", built_in_effort: "", legacy_fallback_key: None },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V2FallbackDisplayKind {
    Disabled,
    Configured,
    None,
}

#[derive(Debug, Clone, Copy)]
pub struct V2ProviderFallbackDisplayRule {
    pub is_disabled: Option<bool>,
    pub has_fallback: Option<bool>,
    pub kind: V2FallbackDisplayKind,
    pub css_cls: &'static str,
}

// @table:decisions object=UiV2ProviderFallbackDisplay kind=provider_fallback_display module=dual_layer_settings_chip
pub const V2_PROVIDER_FALLBACK_DISPLAY_TABLE: &[V2ProviderFallbackDisplayRule] = &[
    V2ProviderFallbackDisplayRule {
        is_disabled: Some(true),
        has_fallback: None,
        kind: V2FallbackDisplayKind::Disabled,
        css_cls: "is-disabled",
    },
    V2ProviderFallbackDisplayRule {
        is_disabled: Some(false),
        has_fallback: Some(true),
        kind: V2FallbackDisplayKind::Configured,
        css_cls: "is-configured",
    },
    V2ProviderFallbackDisplayRule {
        is_disabled: Some(false),
        has_fallback: Some(false),
        kind: V2FallbackDisplayKind::None,
        css_cls: "is-muted",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V2RouteScopeKind {
    Global,
    Ceo,
    Project,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V2EffectiveRouteOrigin {
    GlobalDefault,
    GlobalRoleExplicit,
    CeoExplicit,
    ProjectDefault,
    ProjectRoleExplicit,
    InheritedProjectDefault,
    InheritedGlobalRole,
    InheritedGlobalDefault,
    Unconfigured,
}

#[derive(Debug, Clone, Copy)]
pub struct V2ProviderEffectiveRouteRule {
    pub scope: Option<V2RouteScopeKind>,
    pub is_default_row: Option<bool>,
    pub has_row_override: Option<bool>,
    pub proj_def_overrides_role: Option<bool>,
    pub has_global_role: Option<bool>,
    pub has_global_def: Option<bool>,
    pub origin: V2EffectiveRouteOrigin,
    pub origin_label: &'static str,
    pub is_inherited: bool,
}

// @table:decisions object=UiV2ProviderEffectiveRoute kind=provider_effective_route module=dual_layer_settings_chip
pub const V2_PROVIDER_EFFECTIVE_ROUTE_TABLE: &[V2ProviderEffectiveRouteRule] = &[
    // Global scope (32 states)
    V2ProviderEffectiveRouteRule { scope: Some(V2RouteScopeKind::Global), is_default_row: Some(true), has_row_override: None, proj_def_overrides_role: None, has_global_role: None, has_global_def: Some(true), origin: V2EffectiveRouteOrigin::GlobalDefault, origin_label: "全局默认", is_inherited: false },
    V2ProviderEffectiveRouteRule { scope: Some(V2RouteScopeKind::Global), is_default_row: Some(true), has_row_override: None, proj_def_overrides_role: None, has_global_role: None, has_global_def: Some(false), origin: V2EffectiveRouteOrigin::Unconfigured, origin_label: "未配置", is_inherited: false },
    V2ProviderEffectiveRouteRule { scope: Some(V2RouteScopeKind::Global), is_default_row: Some(false), has_row_override: Some(true), proj_def_overrides_role: None, has_global_role: None, has_global_def: None, origin: V2EffectiveRouteOrigin::GlobalRoleExplicit, origin_label: "角色指定", is_inherited: false },
    V2ProviderEffectiveRouteRule { scope: Some(V2RouteScopeKind::Global), is_default_row: Some(false), has_row_override: Some(false), proj_def_overrides_role: None, has_global_role: None, has_global_def: Some(true), origin: V2EffectiveRouteOrigin::InheritedGlobalDefault, origin_label: "继承全局默认", is_inherited: true },
    V2ProviderEffectiveRouteRule { scope: Some(V2RouteScopeKind::Global), is_default_row: Some(false), has_row_override: Some(false), proj_def_overrides_role: None, has_global_role: None, has_global_def: Some(false), origin: V2EffectiveRouteOrigin::Unconfigured, origin_label: "未配置", is_inherited: false },
    // CEO scope (32 states)
    V2ProviderEffectiveRouteRule { scope: Some(V2RouteScopeKind::Ceo), is_default_row: None, has_row_override: Some(true), proj_def_overrides_role: None, has_global_role: None, has_global_def: None, origin: V2EffectiveRouteOrigin::CeoExplicit, origin_label: "CEO 指定", is_inherited: false },
    V2ProviderEffectiveRouteRule { scope: Some(V2RouteScopeKind::Ceo), is_default_row: None, has_row_override: Some(false), proj_def_overrides_role: None, has_global_role: None, has_global_def: Some(true), origin: V2EffectiveRouteOrigin::InheritedGlobalDefault, origin_label: "继承全局默认", is_inherited: true },
    V2ProviderEffectiveRouteRule { scope: Some(V2RouteScopeKind::Ceo), is_default_row: None, has_row_override: Some(false), proj_def_overrides_role: None, has_global_role: None, has_global_def: Some(false), origin: V2EffectiveRouteOrigin::Unconfigured, origin_label: "未配置", is_inherited: false },
    // Project scope (32 states)
    V2ProviderEffectiveRouteRule { scope: Some(V2RouteScopeKind::Project), is_default_row: Some(true), has_row_override: Some(true), proj_def_overrides_role: None, has_global_role: None, has_global_def: None, origin: V2EffectiveRouteOrigin::ProjectDefault, origin_label: "项目默认", is_inherited: false },
    V2ProviderEffectiveRouteRule { scope: Some(V2RouteScopeKind::Project), is_default_row: Some(true), has_row_override: Some(false), proj_def_overrides_role: None, has_global_role: None, has_global_def: Some(true), origin: V2EffectiveRouteOrigin::InheritedGlobalDefault, origin_label: "继承全局默认", is_inherited: true },
    V2ProviderEffectiveRouteRule { scope: Some(V2RouteScopeKind::Project), is_default_row: Some(true), has_row_override: Some(false), proj_def_overrides_role: None, has_global_role: None, has_global_def: Some(false), origin: V2EffectiveRouteOrigin::Unconfigured, origin_label: "未配置", is_inherited: false },
    V2ProviderEffectiveRouteRule { scope: Some(V2RouteScopeKind::Project), is_default_row: Some(false), has_row_override: Some(true), proj_def_overrides_role: None, has_global_role: None, has_global_def: None, origin: V2EffectiveRouteOrigin::ProjectRoleExplicit, origin_label: "项目角色指定", is_inherited: false },
    V2ProviderEffectiveRouteRule { scope: Some(V2RouteScopeKind::Project), is_default_row: Some(false), has_row_override: Some(false), proj_def_overrides_role: Some(true), has_global_role: None, has_global_def: None, origin: V2EffectiveRouteOrigin::InheritedProjectDefault, origin_label: "继承项目默认", is_inherited: true },
    V2ProviderEffectiveRouteRule { scope: Some(V2RouteScopeKind::Project), is_default_row: Some(false), has_row_override: Some(false), proj_def_overrides_role: Some(false), has_global_role: Some(true), has_global_def: None, origin: V2EffectiveRouteOrigin::InheritedGlobalRole, origin_label: "继承全局角色", is_inherited: true },
    V2ProviderEffectiveRouteRule { scope: Some(V2RouteScopeKind::Project), is_default_row: Some(false), has_row_override: Some(false), proj_def_overrides_role: Some(false), has_global_role: Some(false), has_global_def: Some(true), origin: V2EffectiveRouteOrigin::InheritedGlobalDefault, origin_label: "继承全局默认", is_inherited: true },
    V2ProviderEffectiveRouteRule { scope: Some(V2RouteScopeKind::Project), is_default_row: Some(false), has_row_override: Some(false), proj_def_overrides_role: Some(false), has_global_role: Some(false), has_global_def: Some(false), origin: V2EffectiveRouteOrigin::Unconfigured, origin_label: "未配置", is_inherited: false },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V2EffectiveEffortOrigin {
    RowExplicit,
    InheritedGlobalRole,
    BuiltInDefault,
    Default,
}

#[derive(Debug, Clone, Copy)]
pub struct V2ProviderEffectiveEffortRule {
    pub is_project: Option<bool>,
    pub has_row_effort: Option<bool>,
    pub has_global_role_effort: Option<bool>,
    pub has_built_in_effort: Option<bool>,
    pub origin: V2EffectiveEffortOrigin,
    pub origin_label: &'static str,
    pub is_muted: bool,
}

// @table:decisions object=UiV2ProviderEffectiveEffort kind=provider_effective_effort module=dual_layer_settings_chip
pub const V2_PROVIDER_EFFECTIVE_EFFORT_TABLE: &[V2ProviderEffectiveEffortRule] = &[
    V2ProviderEffectiveEffortRule { is_project: None, has_row_effort: Some(true), has_global_role_effort: None, has_built_in_effort: None, origin: V2EffectiveEffortOrigin::RowExplicit, origin_label: "", is_muted: false },
    V2ProviderEffectiveEffortRule { is_project: Some(true), has_row_effort: Some(false), has_global_role_effort: Some(true), has_built_in_effort: None, origin: V2EffectiveEffortOrigin::InheritedGlobalRole, origin_label: "继承全局角色", is_muted: true },
    V2ProviderEffectiveEffortRule { is_project: Some(true), has_row_effort: Some(false), has_global_role_effort: Some(false), has_built_in_effort: Some(true), origin: V2EffectiveEffortOrigin::BuiltInDefault, origin_label: "内置默认", is_muted: true },
    V2ProviderEffectiveEffortRule { is_project: Some(true), has_row_effort: Some(false), has_global_role_effort: Some(false), has_built_in_effort: Some(false), origin: V2EffectiveEffortOrigin::Default, origin_label: "", is_muted: true },
    V2ProviderEffectiveEffortRule { is_project: Some(false), has_row_effort: Some(false), has_global_role_effort: None, has_built_in_effort: Some(true), origin: V2EffectiveEffortOrigin::BuiltInDefault, origin_label: "内置默认", is_muted: true },
    V2ProviderEffectiveEffortRule { is_project: Some(false), has_row_effort: Some(false), has_global_role_effort: None, has_built_in_effort: Some(false), origin: V2EffectiveEffortOrigin::Default, origin_label: "", is_muted: true },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V2EffectiveFallbackKind {
    Disabled,
    Configured,
    InheritedProjectDisabled,
    InheritedProjectDefault,
    InheritedDisabled,
    InheritedConfigured,
    InheritedGlobalDefault,
    None,
}

#[derive(Debug, Clone, Copy)]
pub struct V2ProviderEffectiveFallbackRule {
    pub row_disabled: Option<bool>,
    pub row_has_fb: Option<bool>,
    pub is_default_row: Option<bool>,
    pub is_project: Option<bool>,
    pub proj_def_disabled: Option<bool>,
    pub proj_def_has_fb: Option<bool>,
    pub global_role_disabled: Option<bool>,
    pub global_role_has_fb: Option<bool>,
    pub global_def_has_fb: Option<bool>,
    pub kind: V2EffectiveFallbackKind,
    pub css_cls: &'static str,
    pub origin_label: &'static str,
    pub is_inherited: bool,
}

// @table:decisions object=UiV2ProviderEffectiveFallback kind=provider_effective_fallback module=dual_layer_settings_chip
// 4-tier cascading override (strict replacement):
//   Project Role > Project Default > Global Role > Global Default
pub const V2_PROVIDER_EFFECTIVE_FALLBACK_TABLE: &[V2ProviderEffectiveFallbackRule] = &[
    // 1. Explicit row disable always wins
    V2ProviderEffectiveFallbackRule { row_disabled: Some(true), row_has_fb: None, is_default_row: None, is_project: None, proj_def_disabled: None, proj_def_has_fb: None, global_role_disabled: None, global_role_has_fb: None, global_def_has_fb: None, kind: V2EffectiveFallbackKind::Disabled, css_cls: "is-disabled", origin_label: "", is_inherited: false },
    // 2. Explicit row fallback (default row vs role row)
    V2ProviderEffectiveFallbackRule { row_disabled: Some(false), row_has_fb: Some(true), is_default_row: Some(true), is_project: Some(false), proj_def_disabled: None, proj_def_has_fb: None, global_role_disabled: None, global_role_has_fb: None, global_def_has_fb: None, kind: V2EffectiveFallbackKind::Configured, css_cls: "is-configured", origin_label: "全局默认回退", is_inherited: false },
    V2ProviderEffectiveFallbackRule { row_disabled: Some(false), row_has_fb: Some(true), is_default_row: Some(true), is_project: Some(true), proj_def_disabled: None, proj_def_has_fb: None, global_role_disabled: None, global_role_has_fb: None, global_def_has_fb: None, kind: V2EffectiveFallbackKind::Configured, css_cls: "is-configured", origin_label: "项目默认回退", is_inherited: false },
    V2ProviderEffectiveFallbackRule { row_disabled: Some(false), row_has_fb: Some(true), is_default_row: Some(false), is_project: Some(false), proj_def_disabled: None, proj_def_has_fb: None, global_role_disabled: None, global_role_has_fb: None, global_def_has_fb: None, kind: V2EffectiveFallbackKind::Configured, css_cls: "is-configured", origin_label: "角色指定", is_inherited: false },
    V2ProviderEffectiveFallbackRule { row_disabled: Some(false), row_has_fb: Some(true), is_default_row: Some(false), is_project: Some(true), proj_def_disabled: None, proj_def_has_fb: None, global_role_disabled: None, global_role_has_fb: None, global_def_has_fb: None, kind: V2EffectiveFallbackKind::Configured, css_cls: "is-configured", origin_label: "项目角色指定", is_inherited: false },
    // 3. Default row without override
    V2ProviderEffectiveFallbackRule { row_disabled: Some(false), row_has_fb: Some(false), is_default_row: Some(true), is_project: Some(false), proj_def_disabled: None, proj_def_has_fb: None, global_role_disabled: None, global_role_has_fb: None, global_def_has_fb: None, kind: V2EffectiveFallbackKind::None, css_cls: "is-muted", origin_label: "", is_inherited: false },
    V2ProviderEffectiveFallbackRule { row_disabled: Some(false), row_has_fb: Some(false), is_default_row: Some(true), is_project: Some(true), proj_def_disabled: None, proj_def_has_fb: None, global_role_disabled: None, global_role_has_fb: None, global_def_has_fb: Some(true), kind: V2EffectiveFallbackKind::InheritedGlobalDefault, css_cls: "is-configured is-inherited", origin_label: "继承全局默认", is_inherited: true },
    V2ProviderEffectiveFallbackRule { row_disabled: Some(false), row_has_fb: Some(false), is_default_row: Some(true), is_project: Some(true), proj_def_disabled: None, proj_def_has_fb: None, global_role_disabled: None, global_role_has_fb: None, global_def_has_fb: Some(false), kind: V2EffectiveFallbackKind::None, css_cls: "is-muted", origin_label: "", is_inherited: false },
    // 4. Global / CEO role row without override -> falls back to global default fallback
    V2ProviderEffectiveFallbackRule { row_disabled: Some(false), row_has_fb: Some(false), is_default_row: Some(false), is_project: Some(false), proj_def_disabled: None, proj_def_has_fb: None, global_role_disabled: None, global_role_has_fb: None, global_def_has_fb: Some(true), kind: V2EffectiveFallbackKind::InheritedGlobalDefault, css_cls: "is-configured is-inherited", origin_label: "继承全局默认", is_inherited: true },
    V2ProviderEffectiveFallbackRule { row_disabled: Some(false), row_has_fb: Some(false), is_default_row: Some(false), is_project: Some(false), proj_def_disabled: None, proj_def_has_fb: None, global_role_disabled: None, global_role_has_fb: None, global_def_has_fb: Some(false), kind: V2EffectiveFallbackKind::None, css_cls: "is-muted", origin_label: "", is_inherited: false },
    // 5. Project role row without override -> Project Default > Global Role > Global Default
    V2ProviderEffectiveFallbackRule { row_disabled: Some(false), row_has_fb: Some(false), is_default_row: Some(false), is_project: Some(true), proj_def_disabled: Some(true), proj_def_has_fb: None, global_role_disabled: None, global_role_has_fb: None, global_def_has_fb: None, kind: V2EffectiveFallbackKind::InheritedProjectDisabled, css_cls: "is-disabled", origin_label: "继承项目默认", is_inherited: true },
    V2ProviderEffectiveFallbackRule { row_disabled: Some(false), row_has_fb: Some(false), is_default_row: Some(false), is_project: Some(true), proj_def_disabled: Some(false), proj_def_has_fb: Some(true), global_role_disabled: None, global_role_has_fb: None, global_def_has_fb: None, kind: V2EffectiveFallbackKind::InheritedProjectDefault, css_cls: "is-configured is-inherited", origin_label: "继承项目默认", is_inherited: true },
    V2ProviderEffectiveFallbackRule { row_disabled: Some(false), row_has_fb: Some(false), is_default_row: Some(false), is_project: Some(true), proj_def_disabled: Some(false), proj_def_has_fb: Some(false), global_role_disabled: Some(true), global_role_has_fb: None, global_def_has_fb: None, kind: V2EffectiveFallbackKind::InheritedDisabled, css_cls: "is-disabled", origin_label: "继承全局角色", is_inherited: true },
    V2ProviderEffectiveFallbackRule { row_disabled: Some(false), row_has_fb: Some(false), is_default_row: Some(false), is_project: Some(true), proj_def_disabled: Some(false), proj_def_has_fb: Some(false), global_role_disabled: Some(false), global_role_has_fb: Some(true), global_def_has_fb: None, kind: V2EffectiveFallbackKind::InheritedConfigured, css_cls: "is-configured is-inherited", origin_label: "继承全局角色", is_inherited: true },
    V2ProviderEffectiveFallbackRule { row_disabled: Some(false), row_has_fb: Some(false), is_default_row: Some(false), is_project: Some(true), proj_def_disabled: Some(false), proj_def_has_fb: Some(false), global_role_disabled: Some(false), global_role_has_fb: Some(false), global_def_has_fb: Some(true), kind: V2EffectiveFallbackKind::InheritedGlobalDefault, css_cls: "is-configured is-inherited", origin_label: "继承全局默认", is_inherited: true },
    V2ProviderEffectiveFallbackRule { row_disabled: Some(false), row_has_fb: Some(false), is_default_row: Some(false), is_project: Some(true), proj_def_disabled: Some(false), proj_def_has_fb: Some(false), global_role_disabled: Some(false), global_role_has_fb: Some(false), global_def_has_fb: Some(false), kind: V2EffectiveFallbackKind::None, css_cls: "is-muted", origin_label: "", is_inherited: false },
];

struct ResolvedRouteView {
    effective_provider: String,
    display_value: String,
    origin_label: &'static str,
    is_inherited: bool,
    has_effective: bool,
}

fn format_prov_model(provider: &str, model: &str) -> String {
    let p = provider.trim();
    let m = model.trim();
    mux::mux2_owned(
        p.is_empty(),
        String::new(),
        mux::mux2_owned(m.is_empty(), p.to_string(), format!("{p} / {m}")),
    )
}

fn canonical_provider_key(raw: &str) -> String {
    let s = raw.trim().to_ascii_lowercase();
    mux::mux2_owned(
        s == "codex" || s == "codex-oauth",
        "codex-oauth".to_string(),
        s,
    )
}

fn pool_default_model(store: &UiV2AppStore, provider_id: &str) -> String {
    let pid = provider_id.trim();
    mux::mux2_lazy(
        pid.is_empty(),
        (),
        |_| String::new(),
        |_| {
            store
                .provider_pool
                .iter()
                .find(|p| p.id == pid)
                .and_then(|p| p.models.first())
                .cloned()
                .unwrap_or_default()
        },
    )
}

fn proj_def_overrides_role(
    proj_def_prov: &str,
    proj_def_model: &str,
    global_role_prov: &str,
    global_def_prov: &str,
) -> bool {
    let pdp = proj_def_prov.trim();
    let pdm = proj_def_model.trim();
    mux::mux2_lazy(
        !pdp.is_empty(),
        (),
        |_| true,
        |_| {
            mux::mux2_lazy(
                pdm.is_empty(),
                (),
                |_| false,
                |_| {
                    let grp = canonical_provider_key(global_role_prov);
                    let gdp = canonical_provider_key(global_def_prov);
                    grp.is_empty() || grp == gdp
                },
            )
        },
    )
}

fn resolve_v2_project_override<'a>(
    store: &'a UiV2AppStore,
    scope: &str,
) -> Option<(&'a str, &'a ProjectProviderOverrideState)> {
    crate::provider_routing::lookup_project_override(store, scope)
}

fn lookup_v2_role_slot<'a>(
    map: &'a BTreeMap<String, RoleRoutingSlot>,
    role_key: &str,
) -> Option<&'a RoleRoutingSlot> {
    let slot = map.get(role_key).filter(|slot| {
        !slot.provider.trim().is_empty()
            || !slot.model.trim().is_empty()
            || !slot.effort.trim().is_empty()
            || !slot.fallback_provider.trim().is_empty()
            || slot.failover_strategy == "disabled"
            || slot.failover_strategy == "none"
    });
    mux::mux_opt_lazy(
        slot,
        |slot| Some(slot),
        || {
            appsdk_table_engine::find_rule(V2_PROVIDER_ROLE_TABLE, |r| r.key == role_key)
                .ok()
                .flatten()
                .and_then(|r| r.legacy_fallback_key)
                .and_then(|legacy| map.get(legacy))
        },
    )
}

fn resolve_v2_effective_route(
    store: &UiV2AppStore,
    scope_kind: V2RouteScopeKind,
    is_default_row: bool,
    row_prov: &str,
    row_model: &str,
    proj_def_prov: &str,
    proj_def_model: &str,
    global_role_prov: &str,
    global_role_model: &str,
) -> ResolvedRouteView {
    let rp = row_prov.trim();
    let rm = row_model.trim();
    let pdp = proj_def_prov.trim();
    let pdm = proj_def_model.trim();
    let grp = global_role_prov.trim();
    let grm = global_role_model.trim();
    let gdp = store.default_provider_id.trim();
    let gdm = store.default_model_id.trim();

    let has_row_override = !rp.is_empty() || !rm.is_empty();
    let has_global_role = !grp.is_empty() || !grm.is_empty();
    let has_global_def = !gdp.is_empty();
    let pdef_ov = scope_kind == V2RouteScopeKind::Project
        && !is_default_row
        && proj_def_overrides_role(pdp, pdm, grp, gdp);

    let rule = appsdk_table_engine::find_rule(V2_PROVIDER_EFFECTIVE_ROUTE_TABLE, |r| {
        r.scope.is_none_or(|v| v == scope_kind)
            && r.is_default_row.is_none_or(|v| v == is_default_row)
            && r.has_row_override.is_none_or(|v| v == has_row_override)
            && r.proj_def_overrides_role.is_none_or(|v| v == pdef_ov)
            && r.has_global_role.is_none_or(|v| v == has_global_role)
            && r.has_global_def.is_none_or(|v| v == has_global_def)
    })
    .ok()
    .flatten()
    .unwrap_or(&V2_PROVIDER_EFFECTIVE_ROUTE_TABLE[1]);

    let pick_model = |prov: &str, explicit: &str| -> String {
        mux::mux2_owned(
            !explicit.is_empty(),
            explicit.to_string(),
            pool_default_model(store, prov),
        )
    };

    let (eff_prov, eff_model) = mux::mux2_lazy(
        rule.origin == V2EffectiveRouteOrigin::GlobalDefault
            || rule.origin == V2EffectiveRouteOrigin::InheritedGlobalDefault,
        (),
        |_| (gdp.to_string(), pick_model(gdp, gdm)),
        |_| {
            mux::mux2_lazy(
                rule.origin == V2EffectiveRouteOrigin::GlobalRoleExplicit
                    || rule.origin == V2EffectiveRouteOrigin::CeoExplicit,
                (),
                |_| {
                    let p = mux::mux2(!rp.is_empty(), rp, gdp);
                    let m = mux::mux2_owned(
                        !rm.is_empty(),
                        rm.to_string(),
                        mux::mux2_owned(
                            p == gdp && !gdm.is_empty(),
                            gdm.to_string(),
                            pool_default_model(store, p),
                        ),
                    );
                    (p.to_string(), m)
                },
                |_| {
                    mux::mux2_lazy(
                        rule.origin == V2EffectiveRouteOrigin::ProjectDefault,
                        (),
                        |_| {
                            let p = mux::mux2(!pdp.is_empty(), pdp, gdp);
                            let m = mux::mux2_owned(
                                !pdm.is_empty(),
                                pdm.to_string(),
                                mux::mux2_owned(
                                    !pdp.is_empty(),
                                    pool_default_model(store, pdp),
                                    pick_model(gdp, gdm),
                                ),
                            );
                            (p.to_string(), m)
                        },
                        |_| {
                            mux::mux2_lazy(
                                rule.origin == V2EffectiveRouteOrigin::ProjectRoleExplicit,
                                (),
                                |_| {
                                    let base_p = mux::mux2(
                                        pdef_ov,
                                        mux::mux2(!pdp.is_empty(), pdp, gdp),
                                        mux::mux2(!grp.is_empty(), grp, gdp),
                                    );
                                    let p = mux::mux2(!rp.is_empty(), rp, base_p);
                                    let m = mux::mux2_owned(
                                        !rm.is_empty(),
                                        rm.to_string(),
                                        mux::mux2_owned(
                                            !rp.is_empty(),
                                            pool_default_model(store, rp),
                                            mux::mux2_owned(
                                                pdef_ov,
                                                pick_model(p, pdm),
                                                pick_model(p, grm),
                                            ),
                                        ),
                                    );
                                    (p.to_string(), m)
                                },
                                |_| {
                                    mux::mux2_lazy(
                                        rule.origin == V2EffectiveRouteOrigin::InheritedProjectDefault,
                                        (),
                                        |_| {
                                            let p = mux::mux2(
                                                !pdp.is_empty(),
                                                pdp,
                                                mux::mux2(!grp.is_empty(), grp, gdp),
                                            );
                                            (p.to_string(), pick_model(p, pdm))
                                        },
                                        |_| {
                                            mux::mux2_lazy(
                                                rule.origin == V2EffectiveRouteOrigin::InheritedGlobalRole,
                                                (),
                                                |_| {
                                                    let p = mux::mux2(!grp.is_empty(), grp, gdp);
                                                    (p.to_string(), pick_model(p, grm))
                                                },
                                                |_| (String::new(), String::new()),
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

    let has_effective = !eff_prov.is_empty();
    let display_value = mux::mux2_owned(
        has_effective,
        format_prov_model(&eff_prov, &eff_model),
        "未配置".to_string(),
    );
    ResolvedRouteView {
        effective_provider: eff_prov,
        display_value,
        origin_label: rule.origin_label,
        is_inherited: rule.is_inherited,
        has_effective,
    }
}

fn resolve_v2_effective_effort(
    is_project: bool,
    row_effort: &str,
    global_role_effort: &str,
    built_in_effort: &str,
) -> (String, &'static str, bool) {
    let re = row_effort.trim();
    let gre = global_role_effort.trim();
    let bi = built_in_effort.trim();
    let rule = appsdk_table_engine::find_rule(V2_PROVIDER_EFFECTIVE_EFFORT_TABLE, |r| {
        r.is_project.is_none_or(|v| v == is_project)
            && r.has_row_effort.is_none_or(|v| v == !re.is_empty())
            && r.has_global_role_effort.is_none_or(|v| v == !gre.is_empty())
            && r.has_built_in_effort.is_none_or(|v| v == !bi.is_empty())
    })
    .ok()
    .flatten()
    .unwrap_or(&V2_PROVIDER_EFFECTIVE_EFFORT_TABLE[5]);
    let val = mux::mux2_owned(
        rule.origin == V2EffectiveEffortOrigin::RowExplicit,
        re.to_string(),
        mux::mux2_owned(
            rule.origin == V2EffectiveEffortOrigin::InheritedGlobalRole,
            gre.to_string(),
            mux::mux2_owned(
                rule.origin == V2EffectiveEffortOrigin::BuiltInDefault,
                bi.to_string(),
                "默认".to_string(),
            ),
        ),
    );
    (val, rule.origin_label, rule.is_muted)
}

fn resolve_v2_effective_fallback(
    row_strategy: &str,
    row_fb_prov: &str,
    row_fb_model: &str,
    is_default_row: bool,
    is_project: bool,
    proj_def_fb_strategy: &str,
    proj_def_fb_prov: &str,
    proj_def_fb_model: &str,
    global_role_strategy: &str,
    global_role_fb_prov: &str,
    global_role_fb_model: &str,
    global_def_fb_prov: &str,
    global_def_fb_model: &str,
) -> (String, &'static str, &'static str, bool) {
    let rs = row_strategy.trim().to_ascii_lowercase();
    let rfp = row_fb_prov.trim();
    let pds = proj_def_fb_strategy.trim().to_ascii_lowercase();
    let pdfp = proj_def_fb_prov.trim();
    let gs = global_role_strategy.trim().to_ascii_lowercase();
    let gfp = global_role_fb_prov.trim();
    let gdfp = global_def_fb_prov.trim();

    let row_disabled = rs == "disabled" || rs == "none";
    let row_has_fb = !rfp.is_empty();
    let proj_def_disabled = pds == "disabled" || pds == "none";
    let proj_def_has_fb = !pdfp.is_empty();
    let g_disabled = gs == "disabled" || gs == "none";
    let g_has_fb = !gfp.is_empty();
    let gd_has_fb = !gdfp.is_empty();

    let rule = appsdk_table_engine::find_rule(V2_PROVIDER_EFFECTIVE_FALLBACK_TABLE, |r| {
        r.row_disabled.is_none_or(|v| v == row_disabled)
            && r.row_has_fb.is_none_or(|v| v == row_has_fb)
            && r.is_default_row.is_none_or(|v| v == is_default_row)
            && r.is_project.is_none_or(|v| v == is_project)
            && r.proj_def_disabled.is_none_or(|v| v == proj_def_disabled)
            && r.proj_def_has_fb.is_none_or(|v| v == proj_def_has_fb)
            && r.global_role_disabled.is_none_or(|v| v == g_disabled)
            && r.global_role_has_fb.is_none_or(|v| v == g_has_fb)
            && r.global_def_has_fb.is_none_or(|v| v == gd_has_fb)
    })
    .ok()
    .flatten()
    .unwrap_or(&V2_PROVIDER_EFFECTIVE_FALLBACK_TABLE[5]);

    let text = mux::mux2_owned(
        rule.kind == V2EffectiveFallbackKind::Configured,
        format!("→ {}", format_prov_model(rfp, row_fb_model)),
        mux::mux2_owned(
            rule.kind == V2EffectiveFallbackKind::InheritedProjectDefault,
            format!("→ {}", format_prov_model(pdfp, proj_def_fb_model)),
            mux::mux2_owned(
                rule.kind == V2EffectiveFallbackKind::InheritedConfigured,
                format!("→ {}", format_prov_model(gfp, global_role_fb_model)),
                mux::mux2_owned(
                    rule.kind == V2EffectiveFallbackKind::InheritedGlobalDefault,
                    format!("→ {}", format_prov_model(gdfp, global_def_fb_model)),
                    mux::mux2_owned(
                        rule.kind == V2EffectiveFallbackKind::None,
                        "—".to_string(),
                        "禁用".to_string(),
                    ),
                ),
            ),
        ),
    );
    (text, rule.css_cls, rule.origin_label, rule.is_inherited)
}

pub struct SettingsViewModel<'a> {
    pub store: &'a UiV2AppStore,
    pub layer: SettingsLayer,
}

fn project_settings_vm(store: &UiV2AppStore) -> Result<SettingsViewModel<'_>, String> {
    Ok(SettingsViewModel {
        store,
        layer: store.drawer.settings_layer,
    })
}

fn render_inline_two_col_picker(
    store: &UiV2AppStore,
    scope: &str,
    role_key: &str,
    field_kind: &str,
    cur_provider: &str,
    cur_model: &str,
    allow_inherit: bool,
    inherit_label: &str,
) -> String {
    let enabled: Vec<_> = store.provider_pool.iter().filter(|p| p.enabled).collect();
    let picker_valid = !store.provider_ui_picker_provider.is_empty()
        && enabled
            .iter()
            .any(|p| p.id == store.provider_ui_picker_provider);
    let cur_valid = !cur_provider.is_empty() && enabled.iter().any(|p| p.id == cur_provider);
    let left_pid = mux::mux2_lazy(
        picker_valid,
        (),
        |_| store.provider_ui_picker_provider.as_str(),
        |_| {
            mux::mux2_lazy(
                cur_valid,
                (),
                |_| cur_provider,
                |_| enabled.first().map(|p| p.id.as_str()).unwrap_or(""),
            )
        },
    );
    let scope_esc = escape_html(scope);
    let role_esc = escape_html(role_key);
    let field_esc = escape_html(field_kind);

    let inherit_html = mux::mux2_lazy(
        allow_inherit,
        (),
        |_| {
            let sel = mux::mux2(
                cur_provider.is_empty() && cur_model.is_empty(),
                " is-selected",
                "",
            );
            let inh_esc = escape_html(mux::mux2(
                inherit_label.is_empty(),
                "继承默认",
                inherit_label,
            ));
            format!(
                r#"<button type="button" class="v2-pick-row{sel}" data-bop="provider:{scope_esc}:set_scoped_route" data-bop-arg1="{role_esc}" data-bop-arg2="{field_esc}" data-bop-arg3=""><span>{inh_esc}</span></button>"#
            )
        },
        |_| String::new(),
    );
    let mut left_html = inherit_html;
    for p in &enabled {
        let act = mux::mux2(p.id == left_pid, " is-active", "");
        let pid_esc = escape_html(&p.id);
        left_html.push_str(&format!(
            r#"<button type="button" class="v2-pick-row{act}" data-bop="provider_ui:{pid_esc}:select_picker_provider"><span>{pid_esc}</span><span class="v2-pick-meta">{}</span></button>"#,
            p.models.len()
        ));
    }

    let right_html = mux::mux_opt_lazy(
        enabled.iter().find(|p| p.id == left_pid),
        |p| {
            let pid_esc = escape_html(&p.id);
            let mut right_html = String::new();
            for m in &p.models {
                let is_sel = cur_provider == p.id && cur_model == *m;
                let cls = mux::mux2(is_sel, "v2-pick-row is-selected", "v2-pick-row");
                let mark = mux::mux2(is_sel, "<span>✓</span>", "");
                let m_esc = escape_html(m);
                right_html.push_str(&format!(
                    r#"<button type="button" class="{cls}" data-bop="provider:{scope_esc}:set_scoped_route" data-bop-arg1="{role_esc}" data-bop-arg2="{field_esc}" data-bop-arg3="{pid_esc}|{m_esc}"><span>{m_esc}</span>{mark}</button>"#
                ));
            }
            right_html.push_str(&mux::mux2_lazy(
                p.models.is_empty(),
                (),
                |_| {
                    format!(
                        r#"<button type="button" class="v2-pick-row" data-bop="provider:{scope_esc}:set_scoped_route" data-bop-arg1="{role_esc}" data-bop-arg2="{field_esc}" data-bop-arg3="{pid_esc}|"><span>使用默认模型</span></button>"#
                    )
                },
                |_| String::new(),
            ));
            right_html
        },
        || r#"<div class="v2-pick-empty">暂无启用 Provider</div>"#.to_string(),
    );

    format!(
        r#"<div class="v2-prov-picker-grid"><div class="v2-prov-picker-col" role="listbox">{left_html}</div><div class="v2-prov-picker-col" role="listbox">{right_html}</div></div><div class="v2-prov-picker-foot"><button type="button" class="text-link-mini" data-bop="provider_ui::close_cell">收起</button></div>"#
    )
}

fn render_effort_picker_html(
    scope_esc: &str,
    role_esc: &str,
    cur_effort: &str,
) -> String {
    let mut pills = String::new();
    let mut push_effort = |key: &str, label: &str| {
        let act = mux::mux2(cur_effort == key, " is-active", "");
        pills.push_str(&format!(
            r#"<button type="button" class="v2-scope-pill{act}" data-bop="provider:{scope_esc}:set_scoped_route" data-bop-arg1="{role_esc}" data-bop-arg2="effort" data-bop-arg3="{}">{}</button>"#,
            escape_html(key),
            escape_html(label),
        ));
    };
    push_effort("", "默认");
    for effort in ha_types::THINKING_EFFORT_CANONICAL_VALUES {
        push_effort(effort, effort);
    }
    format!(
        r#"<div class="v2-prov-effort-row">{pills}<button type="button" class="text-link-mini" data-bop="provider_ui::close_cell">收起</button></div>"#
    )
}

fn render_fallback_picker_html(
    store: &UiV2AppStore,
    scope: &str,
    role_key: &str,
    scope_esc: &str,
    role_esc: &str,
    cur_fb_strategy: &str,
    cur_fb_prov: &str,
    cur_fb_model: &str,
) -> String {
    let row_dis = cur_fb_strategy == "disabled" || cur_fb_strategy == "none";
    let row_has_fb = !cur_fb_prov.trim().is_empty();
    let none_act = mux::mux2(!row_dis && !row_has_fb, " is-active", "");
    let dis_act = mux::mux2(row_dis, " is-active", "");
    let is_global_default = scope == "global" && role_key == "default";
    let inherit_lbl = mux::mux2(is_global_default, "无默认回退", "继承上级");
    let head = format!(
        r#"<div class="v2-prov-effort-row"><button type="button" class="v2-scope-pill{none_act}" data-bop="provider:{scope_esc}:set_scoped_route" data-bop-arg1="{role_esc}" data-bop-arg2="fallback" data-bop-arg3="none">{inherit_lbl}</button><button type="button" class="v2-scope-pill{dis_act}" data-bop="provider:{scope_esc}:set_scoped_route" data-bop-arg1="{role_esc}" data-bop-arg2="fallback" data-bop-arg3="disabled">禁用回退</button></div>"#
    );
    format!(
        "{head}{}",
        render_inline_two_col_picker(
            store,
            scope,
            role_key,
            "fallback",
            cur_fb_prov,
            cur_fb_model,
            false,
            "",
        )
    )
}

fn render_routing_row_html(
    store: &UiV2AppStore,
    scope: &str,
    scope_kind: V2RouteScopeKind,
    role_key: &str,
    label: &str,
    is_default_row: bool,
    cur_prov: &str,
    cur_model: &str,
    cur_effort: &str,
    cur_fb_strategy: &str,
    cur_fb_prov: &str,
    cur_fb_model: &str,
    proj_def_prov: &str,
    proj_def_model: &str,
    proj_def_fb_strategy: &str,
    proj_def_fb_prov: &str,
    proj_def_fb_model: &str,
) -> String {
    let is_proj = scope_kind == V2RouteScopeKind::Project;
    let role_meta = appsdk_table_engine::find_rule(V2_PROVIDER_ROLE_TABLE, |r| r.key == role_key)
        .ok()
        .flatten();
    let global_slot = mux::mux2_lazy(
        is_default_row,
        (),
        |_| None,
        |_| lookup_v2_role_slot(&store.role_routing, role_key),
    );
    let g_prov = global_slot.map(|s| s.provider.as_str()).unwrap_or("");
    let g_model = global_slot.map(|s| s.model.as_str()).unwrap_or("");
    let g_effort = global_slot.map(|s| s.effort.as_str()).unwrap_or("");
    let g_fb_strat = global_slot.map(|s| s.failover_strategy.as_str()).unwrap_or("");
    let g_fb_prov = global_slot.map(|s| s.fallback_provider.as_str()).unwrap_or("");
    let g_fb_model = global_slot.map(|s| s.fallback_model.as_str()).unwrap_or("");
    let built_in_eff = role_meta.map(|r| r.built_in_effort).unwrap_or("");

    let mut route = resolve_v2_effective_route(
        store,
        scope_kind,
        is_default_row,
        cur_prov,
        cur_model,
        proj_def_prov,
        proj_def_model,
        g_prov,
        g_model,
    );
    let tmw_unset = role_key == "tech_master_worker"
        && cur_prov.trim().is_empty()
        && cur_model.trim().is_empty();
    let tmw_bundle_override = tmw_unset.then(|| {
        let slot_has_model = |s: &RoleRoutingSlot| {
            !s.provider.trim().is_empty() || !s.model.trim().is_empty()
        };
        let proj_tm = (scope_kind == V2RouteScopeKind::Project)
            .then(|| resolve_v2_project_override(store, scope))
            .flatten()
            .and_then(|(_, ov)| ov.subagent_defaults.get("tech_master"))
            .filter(|s| slot_has_model(s));
        let global_tmw = (scope_kind == V2RouteScopeKind::Project)
            .then(|| store.role_routing.get("tech_master_worker"))
            .flatten()
            .filter(|s| slot_has_model(s));
        let global_tm = store
            .role_routing
            .get("tech_master")
            .filter(|s| slot_has_model(s));
        let eff_tm_base_p = mux::mux2(
            !proj_def_prov.trim().is_empty(),
            proj_def_prov.trim(),
            store.default_provider_id.trim(),
        );
        let eff_tm_base_m = mux::mux2(
            !proj_def_model.trim().is_empty(),
            proj_def_model.trim(),
            store.default_model_id.trim(),
        );
        mux::mux_opt_lazy(
            proj_tm,
            |s| {
                let p = mux::mux2(!s.provider.trim().is_empty(), s.provider.trim(), eff_tm_base_p);
                let m = mux::mux2(!s.model.trim().is_empty(), s.model.trim(), eff_tm_base_m);
                Some((p.to_string(), m.to_string(), "跟随技术大师"))
            },
            || {
                mux::mux_opt_lazy(
                    global_tmw,
                    |_| None,
                    || {
                        let p = global_tm
                            .map(|s| s.provider.trim())
                            .filter(|s| !s.is_empty())
                            .unwrap_or(eff_tm_base_p);
                        let m = global_tm
                            .map(|s| s.model.trim())
                            .filter(|s| !s.is_empty())
                            .unwrap_or(eff_tm_base_m);
                        (!p.is_empty()).then(|| (p.to_string(), m.to_string(), "跟随技术大师"))
                    },
                )
            },
        )
    }).flatten();
    on_some(tmw_bundle_override, |(eff_p, eff_m, lbl)| {
        let model_disp = mux::mux2_owned(
            !eff_m.trim().is_empty(),
            eff_m,
            pool_default_model(store, &eff_p),
        );
        route.effective_provider = eff_p.clone();
        route.display_value = format_prov_model(&eff_p, &model_disp);
        route.origin_label = lbl;
        route.is_inherited = true;
        route.has_effective = true;
    });
    let inherit_preview = resolve_v2_effective_route(
        store,
        scope_kind,
        is_default_row,
        "",
        "",
        mux::mux2(is_default_row, "", proj_def_prov),
        mux::mux2(is_default_row, "", proj_def_model),
        g_prov,
        g_model,
    );
    let inherit_label = mux::mux2_lazy(
        role_key == "tech_master_worker",
        (),
        |_| "跟随技术大师".to_string(),
        |_| {
            mux::mux2_owned(
                inherit_preview.has_effective,
                format!("{} · {}", inherit_preview.origin_label, inherit_preview.display_value),
                "继承默认（未配置）".to_string(),
            )
        },
    );

    let model_btn_cls = mux::mux2(
        !route.has_effective,
        " is-muted",
        mux::mux2(route.is_inherited, " is-inherited", ""),
    );
    let model_origin_html = mux::mux2_owned(
        route.has_effective && !route.origin_label.is_empty(),
        {
            let tag_cls = mux::mux2(
                route.is_inherited,
                "v2-prov-origin-tag is-inherited",
                "v2-prov-origin-tag is-explicit",
            );
            format!(
                r#"<span class="{tag_cls}">{}</span>"#,
                escape_html(route.origin_label)
            )
        },
        String::new(),
    );

    let (eff_text, eff_origin_label, eff_is_muted) = mux::mux2_lazy(
        is_default_row,
        (),
        |_| ("—".to_string(), "", true),
        |_| resolve_v2_effective_effort(is_proj, cur_effort, g_effort, built_in_eff),
    );
    let eff_muted_cls = mux::mux2(eff_is_muted, " is-muted", "");
    let eff_origin_html = mux::mux2_owned(
        !eff_origin_label.is_empty(),
        format!(
            r#"<span class="v2-prov-origin-tag is-inherited">{}</span>"#,
            escape_html(eff_origin_label)
        ),
        String::new(),
    );

    let (fb_text, fb_cls, fb_origin_label, fb_is_inherited) = resolve_v2_effective_fallback(
        cur_fb_strategy,
        cur_fb_prov,
        cur_fb_model,
        is_default_row,
        is_proj,
        proj_def_fb_strategy,
        proj_def_fb_prov,
        proj_def_fb_model,
        g_fb_strat,
        g_fb_prov,
        g_fb_model,
        &store.default_fallback_provider,
        &store.default_fallback_model,
    );
    let fb_origin_html = mux::mux2_owned(
        !fb_origin_label.is_empty(),
        {
            let tag_cls = mux::mux2(
                fb_is_inherited,
                "v2-prov-origin-tag is-inherited",
                "v2-prov-origin-tag is-explicit",
            );
            format!(
                r#"<span class="{tag_cls}">{}</span>"#,
                escape_html(fb_origin_label)
            )
        },
        String::new(),
    );

    let role_esc = escape_html(role_key);
    let eff_prov_esc = escape_html(&route.effective_provider);
    let fb_prov_esc = escape_html(cur_fb_prov);
    let effort_td_cls = mux::mux2(is_default_row, r#" class="is-empty-mobile""#, "");
    let effort_cell = mux::mux2_lazy(
        is_default_row,
        (),
        |_| r#"<span class="v2-prov-cell-static is-muted">—</span>"#.to_string(),
        |_| {
            format!(
                r#"<button type="button" class="v2-prov-cell-btn{eff_muted_cls}" data-bop="provider_ui:effort:open_cell" data-bop-arg1="{role_esc}"><span class="v2-prov-cell-val">{}</span>{eff_origin_html}</button>"#,
                escape_html(&eff_text)
            )
        },
    );
    let fb_cell = format!(
        r#"<button type="button" class="v2-prov-cell-btn {fb_cls}" data-bop="provider_ui:fallback:open_cell" data-bop-arg1="{role_esc}" data-bop-arg2="{fb_prov_esc}"><span class="v2-prov-cell-val">{}</span>{fb_origin_html}</button>"#,
        escape_html(&fb_text)
    );
    let mut html = format!(
        r#"<tr class="v2-prov-row"><td class="v2-prov-col-role"><span class="v2-prov-role-inner">{}</span></td><td class="v2-prov-col-model" data-label="模型"><button type="button" class="v2-prov-cell-btn{model_btn_cls}" data-bop="provider_ui:model:open_cell" data-bop-arg1="{role_esc}" data-bop-arg2="{eff_prov_esc}"><span class="v2-prov-cell-val">{}</span>{model_origin_html}</button></td><td{effort_td_cls} data-label="思考档位">{effort_cell}</td><td class="v2-prov-col-fb" data-label="回退">{fb_cell}</td></tr>"#,
        escape_html(label),
        escape_html(&route.display_value),
    );

    let open_cell = store
        .provider_ui_open_cell
        .as_ref()
        .filter(|(_, open_key)| open_key == role_key);
    let inner = mux::mux_opt_lazy(
        open_cell,
        |(open_kind, _)| {
            let scope_esc = escape_html(scope);
            mux::mux2_lazy(
                open_kind == "model",
                (),
                |_| {
                    render_inline_two_col_picker(
                        store,
                        scope,
                        role_key,
                        "model",
                        cur_prov,
                        cur_model,
                        !is_default_row || is_proj,
                        &inherit_label,
                    )
                },
                |_| {
                    mux::mux2_lazy(
                        open_kind == "effort",
                        (),
                        |_| render_effort_picker_html(&scope_esc, &role_esc, cur_effort),
                        |_| {
                            mux::mux2_lazy(
                                open_kind == "fallback",
                                (),
                                |_| {
                                    render_fallback_picker_html(
                                        store,
                                        scope,
                                        role_key,
                                        &scope_esc,
                                        &role_esc,
                                        cur_fb_strategy,
                                        cur_fb_prov,
                                        cur_fb_model,
                                    )
                                },
                                |_| String::new(),
                            )
                        },
                    )
                },
            )
        },
        String::new,
    );
    html.push_str(&mux::mux2_lazy(
        inner.is_empty(),
        (),
        |_| String::new(),
        |_| {
            format!(
                r#"<tr class="v2-prov-popover-row"><td colspan="4">{inner}</td></tr>"#
            )
        },
    ));
    html
}

fn render_routing_rows_ceo(store: &UiV2AppStore) -> String {
    let slot = store.role_routing.get("ceo");
    render_routing_row_html(
        store,
        "ceo",
        V2RouteScopeKind::Ceo,
        "ceo",
        "CEO 交互总控",
        false,
        slot.map(|s| s.provider.as_str()).unwrap_or(""),
        slot.map(|s| s.model.as_str()).unwrap_or(""),
        slot.map(|s| s.effort.as_str()).unwrap_or(""),
        slot.map(|s| s.failover_strategy.as_str()).unwrap_or(""),
        slot.map(|s| s.fallback_provider.as_str()).unwrap_or(""),
        slot.map(|s| s.fallback_model.as_str()).unwrap_or(""),
        "",
        "",
        "",
        "",
        "",
    )
}

fn render_routing_rows_scope(
    store: &UiV2AppStore,
    scope: &str,
    scope_kind: V2RouteScopeKind,
    active_ov_pair: Option<(&str, &ProjectProviderOverrideState)>,
) -> String {
    let is_proj = scope_kind == V2RouteScopeKind::Project;
    let (def_p, def_m, def_fb_s, def_fb_p, def_fb_m, role_map) = mux::mux2_lazy(
        is_proj,
        (),
        |_| {
            mux::mux_opt_lazy(
                active_ov_pair,
                |(_, ov)| {
                    (
                        ov.default_provider.as_str(),
                        ov.default_model.as_str(),
                        ov.default_failover_strategy.as_str(),
                        ov.default_fallback_provider.as_str(),
                        ov.default_fallback_model.as_str(),
                        Some(&ov.subagent_defaults),
                    )
                },
                || ("", "", "", "", "", None),
            )
        },
        |_| {
            (
                store.default_provider_id.as_str(),
                store.default_model_id.as_str(),
                mux::mux2(store.default_fallback_provider.trim().is_empty(), "", "on_failure"),
                store.default_fallback_provider.as_str(),
                store.default_fallback_model.as_str(),
                Some(&store.role_routing),
            )
        },
    );
    let proj_def_p = mux::mux2(is_proj, def_p, "");
    let proj_def_m = mux::mux2(is_proj, def_m, "");
    let proj_def_fb_s = mux::mux2(is_proj, def_fb_s, "");
    let proj_def_fb_p = mux::mux2(is_proj, def_fb_p, "");
    let proj_def_fb_m = mux::mux2(is_proj, def_fb_m, "");
    let mut rows_html = String::new();
    rows_html.push_str(&render_routing_row_html(
        store,
        scope,
        scope_kind,
        "default",
        mux::mux2(is_proj, "项目默认", "默认"),
        true,
        def_p,
        def_m,
        "",
        def_fb_s,
        def_fb_p,
        def_fb_m,
        proj_def_p,
        proj_def_m,
        proj_def_fb_s,
        proj_def_fb_p,
        proj_def_fb_m,
    ));
    for role in V2_PROVIDER_ROLE_TABLE.iter().filter(|r| r.is_primary) {
        let slot = role_map.and_then(|m| lookup_v2_role_slot(m, role.key));
        rows_html.push_str(&render_routing_row_html(
            store,
            scope,
            scope_kind,
            role.key,
            role.label,
            false,
            slot.map(|s| s.provider.as_str()).unwrap_or(""),
            slot.map(|s| s.model.as_str()).unwrap_or(""),
            slot.map(|s| s.effort.as_str()).unwrap_or(""),
            slot.map(|s| s.failover_strategy.as_str()).unwrap_or(""),
            slot.map(|s| s.fallback_provider.as_str()).unwrap_or(""),
            slot.map(|s| s.fallback_model.as_str()).unwrap_or(""),
            proj_def_p,
            proj_def_m,
            proj_def_fb_s,
            proj_def_fb_p,
            proj_def_fb_m,
        ));
    }
    let more_lbl = mux::mux2(
        store.provider_ui_show_more_roles,
        "▾ 收起更多角色",
        "▸ 更多角色（记忆审查 · 巡检 · 生图）",
    );
    rows_html.push_str(&format!(
        r#"<tr class="v2-prov-more-row"><td colspan="4"><button type="button" class="text-link-mini" data-bop="provider_ui::toggle_more_roles">{more_lbl}</button></td></tr>"#
    ));
    for role in V2_PROVIDER_ROLE_TABLE.iter().filter(|r| !r.is_primary) {
        let slot = role_map.and_then(|m| lookup_v2_role_slot(m, role.key));
        let customized = slot.is_some_and(|s| {
            !s.provider.is_empty()
                || !s.model.is_empty()
                || !s.effort.is_empty()
                || !s.fallback_provider.is_empty()
                || s.failover_strategy == "disabled"
        });
        let opened = store
            .provider_ui_open_cell
            .as_ref()
            .is_some_and(|(_, k)| k == role.key);
        let keep = store.provider_ui_show_more_roles || customized || opened;
        rows_html.push_str(&mux::mux2_lazy(
            keep,
            (),
            |_| {
                render_routing_row_html(
                    store,
                    scope,
                    scope_kind,
                    role.key,
                    role.label,
                    false,
                    slot.map(|s| s.provider.as_str()).unwrap_or(""),
                    slot.map(|s| s.model.as_str()).unwrap_or(""),
                    slot.map(|s| s.effort.as_str()).unwrap_or(""),
                    slot.map(|s| s.failover_strategy.as_str()).unwrap_or(""),
                    slot.map(|s| s.fallback_provider.as_str()).unwrap_or(""),
                    slot.map(|s| s.fallback_model.as_str()).unwrap_or(""),
                    proj_def_p,
                    proj_def_m,
                    proj_def_fb_s,
                    proj_def_fb_p,
                    proj_def_fb_m,
                )
            },
            |_| String::new(),
        ));
    }
    rows_html
}

fn render_routing_tab(store: &UiV2AppStore) -> String {
    let scope = mux::mux2(
        store.provider_ui_scope.is_empty(),
        "global",
        store.provider_ui_scope.as_str(),
    );
    let is_ceo = scope == "ceo";
    let is_proj = scope != "global" && !is_ceo;
    let scope_kind = mux::mux2(
        is_ceo,
        V2RouteScopeKind::Ceo,
        mux::mux2(is_proj, V2RouteScopeKind::Project, V2RouteScopeKind::Global),
    );
    let active_ov_pair = mux::mux2_lazy(
        is_proj,
        (),
        |_| resolve_v2_project_override(store, scope),
        |_| None,
    );

    let mut covered_override_keys: Vec<&str> = Vec::new();
    let mut scope_ids: Vec<(&str, String, bool)> = vec![
        ("global", "全局".to_string(), false),
        (
            "ceo",
            "CEO 独立路由".to_string(),
            store
                .role_routing
                .get("ceo")
                .is_some_and(|s| !s.provider.is_empty() || !s.model.is_empty()),
        ),
    ];
    for p in &store.projects {
        let matched_ov = resolve_v2_project_override(store, &p.id);
        covered_override_keys.extend(matched_ov.map(|(ov_key, _)| ov_key));
        scope_ids.push((p.id.as_str(), p.name.clone(), matched_ov.is_some()));
    }
    let missing_scopes: Vec<(&str, String, bool)> = store
        .project_provider_overrides
        .keys()
        .filter(|pid| {
            let covered = covered_override_keys.iter().any(|k| *k == pid.as_str());
            let known = scope_ids
                .iter()
                .any(|(id, name, _)| id.eq_ignore_ascii_case(pid) || name.eq_ignore_ascii_case(pid));
            !(covered || known)
        })
        .map(|pid| (pid.as_str(), format!("项目 {pid}"), true))
        .collect();
    scope_ids.extend(missing_scopes);

    let mut scope_html =
        String::from(r#"<div class="v2-prov-scope-bar"><div class="v2-prov-scope-pills">"#);
    for (sid, slabel, has_ov) in &scope_ids {
        let act = mux::mux2(*sid == scope, " is-active", "");
        let dot = mux::mux2(*has_ov, r#"<span class="v2-scope-dot"></span>"#, "");
        scope_html.push_str(&format!(
            r#"<button type="button" class="v2-scope-pill{act}" data-bop="provider_ui:{}:set_scope">{}{dot}</button>"#,
            escape_html(sid),
            escape_html(slabel),
        ));
    }
    scope_html.push_str("</div>");
    scope_html.push_str(&mux::mux_opt_lazy(
        active_ov_pair,
        |(ov_key, _)| {
            format!(
                r#"<button type="button" class="text-link-mini" data-bop="provider:{}:clear_project_override">恢复继承</button>"#,
                escape_html(ov_key)
            )
        },
        String::new,
    ));
    scope_html.push_str("</div>");

    let rows_html = mux::mux2_lazy(
        is_ceo,
        (),
        |_| render_routing_rows_ceo(store),
        |_| render_routing_rows_scope(store, scope, scope_kind, active_ov_pair),
    );
    format!(
        r#"{scope_html}<div class="v2-prov-table-wrap"><table class="v2-prov-table"><thead><tr><th scope="col">角色</th><th scope="col">模型 (Provider / Model)</th><th scope="col">思考档位</th><th scope="col">回退</th></tr></thead><tbody>{rows_html}</tbody></table></div>"#
    )
}

fn render_pool_tab(store: &UiV2AppStore) -> String {
    let pool_hint = mux::mux2(
        is_remote_ui_only_client(&store.bootstrap),
        "支持添加 OpenAI 兼容接口（BYOM / RCC），配置保存至当前所连远端节点。",
        "支持添加 OpenAI 兼容接口（BYOM / RCC），本机离线与远端节点各自独立配置。",
    );
    let mut out = format!(
        r#"<div class="v2-prov-pool-head"><span class="v2-prov-pool-title">连接池</span><div style="display:inline-flex;gap:6px;"><button type="button" class="chip-btn" data-bop="provider:all:health_probe">刷新 / 探活</button><button type="button" class="chip-btn is-active" data-bop="provider_ui:pool_add:open_cell">+ 添加 Provider</button></div></div><div class="context-notice-pill" style="margin-bottom:8px;font-size:11.5px;color:var(--text-2);">{pool_hint}</div>"#,
    );

    let editor_open = store
        .provider_ui_open_cell
        .as_ref()
        .filter(|(k, _)| k == "pool_add" || k == "pool_edit");
    out.push_str(&mux::mux_opt_lazy(
        editor_open,
        |(kind_key, edit_id)| {
            let existing = mux::mux2_lazy(
                kind_key == "pool_edit",
                (),
                |_| store.provider_pool.iter().find(|p| p.id == *edit_id),
                |_| None,
            );
            let (id_val, lbl_val, kind_val, proto_val, base_val, model_val, maxtok_val) =
                mux::mux_opt_lazy(
                    existing,
                    |p| {
                        (
                            escape_html(&p.id),
                            escape_html(&p.label),
                            p.kind.as_str(),
                            p.protocol.as_str(),
                            escape_html(&p.base_url),
                            escape_html(p.models.first().map(String::as_str).unwrap_or("")),
                            p.max_tokens.max(1024),
                        )
                    },
                    || {
                        (
                            String::new(),
                            String::new(),
                            "http",
                            "responses",
                            String::new(),
                            String::new(),
                            32768,
                        )
                    },
                );
            let proto_norm = mux::priority_mux(
                [
                    (proto_val == "chat-completions", "openai-chat"),
                    (proto_val == "anthropic-messages", "anthropic"),
                ],
                mux::mux2(proto_val.is_empty(), "responses", proto_val),
            );
            let key_placeholder = mux::mux2(
                existing.is_some(),
                "留空保持原 API Key 不变",
                "sk-...（本机加密存储，无鉴权可留空）",
            );
            let sel = |cur: &str, v: &str| mux::mux2(cur == v, " selected", "");
            let adv_lbl = mux::mux2(
                store.provider_ui_show_advanced,
                "▾ 收起高级选项",
                "▸ 高级选项",
            );
            let adv_html = mux::mux2_owned(
                store.provider_ui_show_advanced,
                format!(
                    r#"<div class="v2-form-grid-2"><div class="v2-form-field"><label class="v2-form-label" for="input-prov-model">默认模型 ID</label><input type="text" id="input-prov-model" class="mono-input" style="margin-top:0;" value="{model_val}" placeholder="例如 gpt-4o-mini / auto" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false" /></div><div class="v2-form-field"><label class="v2-form-label" for="input-prov-maxtok">最大输出 maxTokens</label><input type="number" id="input-prov-maxtok" class="mono-input" style="margin-top:0;" value="{maxtok_val}" min="1024" max="262144" title="maxTokens" /></div></div>"#
                ),
                format!(
                    r#"<input type="hidden" id="input-prov-model" value="{model_val}" /><input type="hidden" id="input-prov-maxtok" value="{maxtok_val}" />"#
                ),
            );
            format!(
                r#"<div class="group-box" style="margin-bottom:10px;"><div class="mono-field-row"><div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;"><strong style="font-size:13px;">{}</strong><button type="button" class="text-link-mini" data-bop="provider_ui::close_cell">取消</button></div><div class="v2-form-stack"><div class="v2-form-field"><label class="v2-form-label" for="input-prov-base"><span>Base URL</span><span class="v2-form-hint">支持 Tailscale IP</span></label><input type="url" inputmode="url" autocapitalize="off" autocorrect="off" spellcheck="false" id="input-prov-base" class="mono-input" style="margin-top:0;" value="{base_val}" placeholder="http://100.66.1.82:4444 或 https://api.openai.com/v1" autocomplete="off" /></div><div class="v2-form-field"><label class="v2-form-label" for="input-prov-key"><span>API Key</span><button type="button" class="text-link-mini" data-ui-act="toggle-prov-key-vis">显示</button></label><input type="password" autocapitalize="off" autocorrect="off" spellcheck="false" id="input-prov-key" class="mono-input" style="margin-top:0;" placeholder="{key_placeholder}" autocomplete="new-password" /></div><div class="v2-form-grid-2"><div class="v2-form-field"><label class="v2-form-label" for="input-prov-id">Provider ID</label><input type="text" id="input-prov-id" class="mono-input" style="margin-top:0;" value="{id_val}" placeholder="例如 byom-openai" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false" /></div><div class="v2-form-field"><label class="v2-form-label" for="input-prov-label">显示名称</label><input type="text" id="input-prov-label" class="mono-input" style="margin-top:0;" value="{lbl_val}" placeholder="例如 RCC Responses" autocomplete="off" /></div></div><div class="v2-form-grid-2"><div class="v2-form-field"><label class="v2-form-label" for="input-prov-kind">类型</label><select id="input-prov-kind" class="mono-input" style="margin-top:0;"><option value="http"{}>HTTP / BYOM</option><option value="codex-oauth"{}>Codex OAuth</option><option value="agy"{}>AGY</option><option value="pi"{}>Pi</option></select></div><div class="v2-form-field"><label class="v2-form-label" for="input-prov-proto">协议</label><select id="input-prov-proto" class="mono-input" style="margin-top:0;"><option value="responses"{}>responses (OpenAI / RCC)</option><option value="openai-chat"{}>openai-chat (OpenAI Chat 兼容)</option><option value="anthropic"{}>anthropic (Anthropic Messages)</option></select></div></div><div><button type="button" class="text-link-mini" data-bop="provider_ui::toggle_advanced">{adv_lbl}</button></div>{adv_html}<div class="v2-form-actions"><button type="button" class="mini-pill-action" data-bop="provider_ui::close_cell">取消</button><button type="button" class="mini-pill-action" data-bop-form="provider-upsert" style="background:var(--text);color:var(--bg);font-weight:650;">保存</button></div></div></div></div>"#,
                mux::mux2_owned(
                    existing.is_some(),
                    format!("编辑 {id_val}"),
                    "添加 Provider / BYOM".to_string()
                ),
                sel(kind_val, "http"),
                sel(kind_val, "codex-oauth"),
                sel(kind_val, "agy"),
                sel(kind_val, "pi"),
                sel(proto_norm, "responses"),
                sel(proto_norm, "openai-chat"),
                sel(proto_norm, "anthropic"),
            )
        },
        String::new,
    ));

    let mut pool_rows = String::new();
    for p in &store.provider_pool {
        let is_cur = p.id == store.default_provider_id;
        let dot_cls = mux::mux2(
            !p.enabled,
            "off",
            mux::mux2(p.healthy, "ok", "prob"),
        );
        let pid_esc = escape_html(&p.id);
        let def_tag = mux::mux2(
            is_cur,
            r#"<span class="v2-prov-def-tag">默认</span>"#,
            "",
        );
        let type_lbl = mux::mux2_owned(
            p.kind == "http" && !p.protocol.is_empty(),
            format!("HTTP · {}", p.protocol),
            p.kind.clone(),
        );
        let status_txt = mux::mux2_owned(
            !p.quota_note.is_empty(),
            p.quota_note.clone(),
            mux::mux2_owned(p.enabled, "可用".to_string(), "已停用".to_string()),
        );
        let url_html = mux::mux2_lazy(
            !p.base_url.trim().is_empty(),
            (),
            |_| {
                format!(
                    r#"<div class="v2-prov-pool-url">{}</div>"#,
                    escape_html(p.base_url.trim())
                )
            },
            |_| String::new(),
        );
        pool_rows.push_str(&format!(
            r#"<tr class="v2-prov-pool-row"><td class="v2-prov-pool-dot" data-label="状态"><span class="dot {dot_cls}"></span></td><td class="v2-prov-pool-name" data-label="名称"><strong>{}</strong>{def_tag}<span class="v2-pick-meta"> {pid_esc}</span>{url_html}</td><td class="v2-pick-meta" data-label="类型">{}</td><td class="is-num" data-label="模型">{}</td><td class="v2-pick-meta" data-label="状态">{}</td><td class="is-ops"><button type="button" class="chip-btn" data-bop="provider_ui:pool_edit:open_cell" data-bop-arg1="{pid_esc}">编辑</button><button type="button" class="chip-btn" data-bop="provider_ui:pool_menu:open_cell" data-bop-arg1="{pid_esc}">···</button></td></tr>"#,
            escape_html(&p.label),
            escape_html(&type_lbl),
            p.models.len(),
            escape_html(&status_txt),
        ));
        let menu_open = store
            .provider_ui_open_cell
            .as_ref()
            .is_some_and(|(k, id)| k == "pool_menu" && id == &p.id);
        pool_rows.push_str(&mux::mux2_lazy(
            menu_open,
            (),
            |_| {
                let mut btns = Vec::new();
                btns.extend(mux::mux2_owned(
                    !is_cur && p.enabled,
                    vec![render_chip_btn(&ChipBtn::bop(
                        "设为默认",
                        &format!("provider:{pid_esc}:set_defaults"),
                        None,
                        false,
                    ))],
                    Vec::new(),
                ));
                btns.push(render_chip_btn(&ChipBtn::bop(
                    "探针验证",
                    &format!("provider:{pid_esc}:probe"),
                    Some(&p.kind),
                    false,
                )));
                btns.push(render_chip_btn(&ChipBtn::bop(
                    "拉取模型",
                    &format!("provider:{pid_esc}:discover_models"),
                    Some(&p.kind),
                    false,
                )));
                btns.extend(mux::mux2_owned(
                    p.kind.contains("oauth"),
                    vec![
                        render_chip_btn(&ChipBtn::bop(
                            "导入本机凭证",
                            &format!("provider:{pid_esc}:oauth_import_local"),
                            None,
                            false,
                        )),
                        render_chip_btn(&ChipBtn::bop(
                            "浏览器 OAuth",
                            &format!("provider:{pid_esc}:oauth_start"),
                            None,
                            false,
                        )),
                    ],
                    Vec::new(),
                ));
                btns.push(render_chip_btn(&ChipBtn::bop(
                    "移除",
                    &format!("provider:{pid_esc}:delete"),
                    None,
                    false,
                )));
                format!(
                    r#"<tr class="v2-prov-popover-row"><td colspan="6"><div class="v2-prov-menu-strip">{}</div></td></tr>"#,
                    btns.join("")
                )
            },
            |_| String::new(),
        ));
    }
    pool_rows.push_str(&mux::mux2_lazy(
        store.provider_pool.is_empty(),
        (),
        |_| r#"<tr><td colspan="6" class="v2-pick-empty">连接池为空</td></tr>"#.to_string(),
        |_| String::new(),
    ));
    out.push_str(&format!(
        r#"<div class="v2-prov-table-wrap"><table class="v2-prov-pool-table"><thead><tr><th scope="col">状态</th><th scope="col">名称</th><th scope="col">类型</th><th scope="col" class="is-num">模型</th><th scope="col">额度 / 状态</th><th scope="col" class="is-ops">操作</th></tr></thead><tbody>{pool_rows}</tbody></table></div>"#
    ));
    out
}

fn render_providers_sub_tab(store: &UiV2AppStore, out: &mut String) {
    let host_name = store
        .hosts
        .iter()
        .find(|h| h.host_id == store.conn.connected_host_id)
        .map(|h| h.display_name.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&store.conn.connected_host_id);
    let target_lbl = mux::mux2_owned(
        is_connected_to_local_android(store),
        "本机手机".to_string(),
        format!("远端 · {}", escape_html(host_name)),
    );
    let enabled_cnt = store.provider_pool.iter().filter(|p| p.enabled).count();
    out.push_str(&format!(
        r#"<div class="context-notice-pill" style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:8px;font-size:11.5px;color:var(--text-2);"><span>当前配置：<strong style="color:var(--text);">{target_lbl}</strong> · 已启用 {enabled_cnt} 个 Provider</span><button type="button" class="mini-pill-action" data-bop="provider_ui:pool_add:open_cell" style="background:var(--text);color:var(--bg);font-weight:650;flex-shrink:0;">+ 添加 Provider</button></div>"#
    ));
    let tab = mux::mux2(store.provider_ui_tab == "routing", "routing", "pool");
    let mut tabs_html = String::from(r#"<div class="v2-prov-subtabs" role="tablist">"#);
    for t in V2_PROVIDER_SUB_TAB_TABLE {
        let act = mux::mux2(t.key == tab, " is-active", "");
        tabs_html.push_str(&format!(
            r#"<button type="button" role="tab" class="v2-scope-pill{act}" data-bop="provider_ui:{}:set_tab">{}</button>"#,
            t.key, t.label
        ));
    }
    tabs_html.push_str("</div>");
    out.push_str(&tabs_html);
    out.push_str(&mux::mux2_lazy(
        tab == "routing",
        (),
        |_| render_routing_tab(store),
        |_| render_pool_tab(store),
    ));
}

fn render_channels_sub_tab(store: &UiV2AppStore) -> String {
    let qq_rows = vec![
        PlanarGroupRow {
            leading_icon: Some((
                IconId::SysQqbot,
                mux::mux2(
                    store.remote_flags.qq_gateway_on,
                    DotSemantic::Normal,
                    DotSemantic::Abnormal,
                ),
            )),
            title: "QQ Bot 双向指令网关".into(),
            subtitle: Some("凭据私有隔离落盘 · 零明文回显".into()),
            trailing_text: Some(
                mux::mux2(
                    store.remote_flags.qq_gateway_on,
                    "在线正常 · 停用",
                    "已停用 · 启动",
                )
                .into(),
            ),
            trailing_dot: mux::mux2(
                store.remote_flags.qq_gateway_on,
                DotSemantic::Normal,
                DotSemantic::Abnormal,
            ),
            action_attr: Some(("data-remote-flag".into(), "qq_gateway".into())),
            highlighted: false,
        },
        PlanarGroupRow::interactive(
            Some((IconId::SysQqbot, DotSemantic::Normal)),
            "生成 QQ Bot 一次性绑定配对码",
            Some("用于在 QQ 机器人私聊中绑定当前总控身份".into()),
            "生成 ›",
            "data-bop",
            "qqbot:global:pair_code",
        ),
        PlanarGroupRow::static_kv(
            "跨机 ZTerm 隧道代理 (/acp)",
            "协议 v1 已就绪",
            DotSemantic::Normal,
        ),
    ];
    render_planar_group_box(&qq_rows)
}

fn render_safety_sub_tab(store: &UiV2AppStore) -> String {
    let pending_rows = mux::mux2_lazy(
        store.daemon_permissions.is_empty(),
        (),
        |_| {
            let pending_text = mux::mux2(
                store.live_sync_enabled,
                "正在读取实时权限...",
                "未连接守护进程",
            );
            vec![PlanarGroupRow::static_kv(
                "宿主机系统权限探测 (daemon.permissions)",
                pending_text,
                DotSemantic::None,
            )]
        },
        |_| {
            let mut rows = Vec::new();
            for perm in &store.daemon_permissions {
                let granted = perm.status == "granted" || perm.status == "not_applicable";
                let dot = mux::mux2(
                    perm.needs_restart || (!granted && perm.required),
                    DotSemantic::Abnormal,
                    mux::mux2(granted, DotSemantic::Normal, DotSemantic::None),
                );
                let subtitle = mux::mux2_owned(
                    !perm.reason.is_empty(),
                    Some(perm.reason.clone()),
                    None,
                );
                let restart_row = PlanarGroupRow::interactive(
                    Some((IconId::ToolGuard, DotSemantic::Abnormal)),
                    perm.name.clone(),
                    subtitle.clone(),
                    "需重启生效 ›",
                    "data-bop",
                    "daemon:local:restart",
                );
                let activate_row = PlanarGroupRow::interactive(
                    Some((IconId::ToolGuard, dot)),
                    perm.name.clone(),
                    subtitle.clone(),
                    "请求授权 ›",
                    "data-bop",
                    format!("daemon:{}:permission_activate", perm.id),
                );
                let label = mux::mux2(
                    perm.status == "granted",
                    "已授权",
                    mux::mux2(perm.status == "not_applicable", "免授权", "未授权"),
                );
                let static_row = PlanarGroupRow {
                    leading_icon: Some((IconId::ToolGuard, dot)),
                    title: perm.name.clone(),
                    subtitle,
                    trailing_text: Some(label.into()),
                    trailing_dot: dot,
                    action_attr: None,
                    highlighted: false,
                };
                rows.push(mux::mux2_owned(
                    perm.needs_restart,
                    restart_row,
                    mux::mux2_owned(!granted && perm.can_activate, activate_row, static_row),
                ));
            }
            rows.extend(mux::mux2_owned(
                store.daemon_permissions_any_needs_restart,
                vec![PlanarGroupRow::interactive(
                    Some((IconId::ActRerun, DotSemantic::Abnormal)),
                    "重启守护进程以应用最新系统权限",
                    Some("触发无损冻结并自重启 (daemon.restart)".into()),
                    "立即重启 ›",
                    "data-bop",
                    "daemon:local:restart",
                )],
                Vec::new(),
            ));
            rows
        },
    );
    let mut safety_rows = Vec::new();
    safety_rows.extend(is_storage_bridge_client(&store.bootstrap).then(|| {
        PlanarGroupRow::interactive(
            Some((IconId::SysGear, DotSemantic::Normal)),
            "Android 系统权限向导",
            Some("一次性检查通知、存储、悬浮窗与电池优化权限".into()),
            "打开向导 ›",
            "data-bop",
            "android:local:open_permission_setup",
        )
    }));
    safety_rows.extend(pending_rows);
    safety_rows.push(PlanarGroupRow {
        leading_icon: Some((
            IconId::ToolGuard,
            mux::mux2(
                store.remote_flags.sandbox_fence_on,
                DotSemantic::Normal,
                DotSemantic::Abnormal,
            ),
        )),
        title: "破坏性命令与系统目录写守卫 (/api/safety-guard)".into(),
        subtitle: Some("拦截高危删除与受保护系统/凭据目录改写".into()),
        trailing_text: Some(
            mux::mux2(
                store.remote_flags.sandbox_fence_on,
                "强制保护中",
                "已放宽",
            )
            .into(),
        ),
        trailing_dot: mux::mux2(
            store.remote_flags.sandbox_fence_on,
            DotSemantic::Normal,
            DotSemantic::Abnormal,
        ),
        action_attr: Some(("data-remote-flag".into(), "sandbox_fence".into())),
        highlighted: false,
    });
    let mut out = String::new();
    out.push_str(&render_planar_group_box(&safety_rows));
    out.push_str(&render_sec_label(
        &format!(
            "本地机器密码保险箱（私有隔离 · 已存 {} 台）",
            store.vault_entries.len()
        ),
        "Vault",
    ));
    out.push_str(&mux::mux2_lazy(
        store.vault_entries.is_empty(),
        (),
        |_| String::new(),
        |_| {
            let v_rows: Vec<PlanarGroupRow> = store
                .vault_entries
                .iter()
                .map(|v| {
                    PlanarGroupRow::interactive(
                        Some((IconId::ToolGuard, DotSemantic::Normal)),
                        format!("{} ({})", v.label, v.device_key),
                        Some(v.badges.clone()),
                        "删除 ×",
                        "data-bop",
                        format!("vault:{}:delete", v.device_key),
                    )
                })
                .collect();
            render_planar_group_box(&v_rows)
        },
    ));
    out.push_str(
        r#"<div class="group-box"><div class="mono-field-row"><div class="v2-form-stack"><div class="v2-form-hint">新增/更新机器 sudo & SSH 凭证（仅存本机 ~/.humanagent/security/machine-vault.json）</div><div class="v2-form-grid-2"><div class="v2-form-field"><label class="v2-form-label" for="input-vault-dev">机器标识</label><input type="text" id="input-vault-dev" class="mono-input" style="margin-top:0;" placeholder="例如 hk-vps" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false" /></div><div class="v2-form-field"><label class="v2-form-label" for="input-vault-user">账号</label><input type="text" id="input-vault-user" class="mono-input" style="margin-top:0;" placeholder="例如 root" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false" /></div></div><div class="v2-form-field"><label class="v2-form-label" for="input-vault-pw">sudo / SSH 密码</label><input type="password" id="input-vault-pw" class="mono-input" style="margin-top:0;" placeholder="绝不回传明文" autocomplete="new-password" /></div><div class="v2-form-actions"><button type="button" class="mini-pill-action" data-bop-form="vault-save" style="background:var(--text);color:var(--bg);font-weight:650;">保存保险箱</button></div></div></div></div>"#,
    );
    out
}

const UPGRADE_CATEGORY_LABELS: &[(&str, &str)] = &[
    ("low_risk_plugin", "低风险插件"),
    ("high_risk_plugin", "高风险插件"),
    ("kernel_ota", "内核 OTA"),
];

fn upgrade_category_label(category: &str) -> &'static str {
    appsdk_table_engine::find_rule(UPGRADE_CATEGORY_LABELS, |(k, _)| *k == category)
        .expect("unique UPGRADE_CATEGORY_LABELS rule")
        .map(|(_, v)| *v)
        .unwrap_or("高风险插件")
}

const UPGRADE_STATUS_META_TABLE: &[(&str, (&str, DotSemantic))] = &[
    ("pendingApproval", ("待审批", DotSemantic::Abnormal)),
    ("approved", ("已批准", DotSemantic::Normal)),
    ("inProgress", ("施工中", DotSemantic::Normal)),
    ("rehearsalPassed", ("排练通过", DotSemantic::Normal)),
    ("completed", ("已完成", DotSemantic::Normal)),
    ("rejected", ("已拒绝", DotSemantic::None)),
];

fn upgrade_status_meta(status: &str) -> (&'static str, DotSemantic) {
    appsdk_table_engine::find_rule(UPGRADE_STATUS_META_TABLE, |(k, _)| *k == status)
        .expect("unique UPGRADE_STATUS_META_TABLE rule")
        .map(|(_, v)| *v)
        .unwrap_or(("未知", DotSemantic::None))
}

fn render_plugins_sub_tab(store: &UiV2AppStore) -> String {
    // Section A: Self-source repo binding
    let mut out = render_sec_label("A. 源码项目与专属升级官绑定", "Self-Source");
    let repo_path = store
        .self_source_repo_path
        .as_deref()
        .unwrap_or("");
    let esc_repo_path = escape_html(repo_path);
    let matched_proj = store.self_source_project();
    let matched_label = mux::mux_opt_lazy(
        matched_proj,
        |p| format!("已匹配：{} ({}) · 专属升级官 {}:tech_master", p.name, p.id, p.id),
        || "未匹配到源码项目（请在下方配置并保存源码仓库绝对路径）".to_string(),
    );
    let matched_dot = mux::mux2(
        matched_proj.is_some(),
        DotSemantic::Normal,
        DotSemantic::Abnormal,
    );
    out.push_str(&render_planar_group_box(&[PlanarGroupRow {
        leading_icon: None,
        title: "源码仓库绑定（isSelfSource）".into(),
        subtitle: Some(matched_label),
        trailing_text: Some(mux::mux2(matched_proj.is_some(), "已匹配", "未匹配").into()),
        trailing_dot: matched_dot,
        action_attr: None,
        highlighted: false,
    }]));
    out.push_str(&format!(
        r#"<div class="group-box" style="margin-top:6px;"><div class="mono-field-row"><div class="v2-form-stack"><div class="v2-form-field"><label class="v2-form-label" for="input-self-source-repo">selfSourceRepoPath</label><input type="text" id="input-self-source-repo" class="mono-input" style="margin-top:0;font-family:var(--mono);" value="{esc_repo_path}" placeholder="/Volumes/extension/code/humanagent" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false" /></div><div class="v2-form-hint">修改后点击保存立即生效，并自动关联该项目的 TechMaster 升级官</div><div class="v2-form-actions"><button type="button" class="mini-pill-action" data-bop-form="runtime-set-self-source-repo" style="background:var(--text);color:var(--bg);font-weight:650;">保存绑定</button></div></div></div></div>"#
    ));

    // Section B: Gate 1 Upgrade Approval Inbox
    let pending_count = store.pending_upgrade_request_count();
    out.push_str(&render_sec_label_spaced(
        "B. 升级审批收件箱（Gate 1 准入审批）",
        &format!("{pending_count} 待批 / 共 {} 项", store.upgrade_inbox.len()),
        12,
    ));
    let inbox_html = mux::mux2_lazy(
        store.upgrade_inbox.is_empty(),
        (),
        |_| render_empty_group_notice("暂无待审批或历史升级请求"),
        |_| {
            let mut sorted: Vec<&crate::store::UpgradeInboxItemVm> =
                store.upgrade_inbox.iter().collect();
            sorted.sort_by(|a, b| {
                let a_p = a.status == "pendingApproval";
                let b_p = b.status == "pendingApproval";
                b_p.cmp(&a_p)
                    .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
            });
            let mut list = String::new();
            for item in sorted {
                let (status_lbl, status_dot) = upgrade_status_meta(&item.status);
                let cat_lbl = upgrade_category_label(&item.category);
                let is_low_risk = item.category == "low_risk_plugin";
                let is_pending = item.status == "pendingApproval";
                let esc_req = escape_html(&item.request_id);
                let esc_cat = escape_html(&item.category);
                let esc_summary = escape_html(&item.summary);
                let esc_cap = escape_html(&item.desired_capability);
                let esc_reporters = escape_html(&item.reporters.join(", "));
                let reporters_display = mux::mux2(
                    item.reporters.is_empty(),
                    "未知",
                    esc_reporters.as_str(),
                );
                let title = format!("{} · {}", item.target_plugin, item.request_id);
                let right_html = format!(
                    r#"<span class="pill-tag">{cat_lbl} ({esc_cat})</span> {}"#,
                    render_dot_label(status_dot, status_lbl, status_dot == DotSemantic::None),
                );
                let mut extra = String::new();
                extra.push_str(&format!(
                    r#"<div style="font-size:12.5px;color:var(--text);margin-top:4px;">{esc_summary}</div>"#
                ));
                when(!item.desired_capability.trim().is_empty(), || {
                    extra.push_str(&format!(
                        r#"<div style="font-size:11.5px;color:var(--text-2);margin-top:3px;">目标能力：{esc_cap}</div>"#
                    ));
                });
                extra.push_str(&format!(
                    r#"<div style="font-size:11.5px;color:var(--text-3);margin-top:3px;">提报次数：{} · 提报方：{reporters_display}</div>"#,
                    item.report_count,
                ));
                on_some(item.triage_summary.as_deref(), |triage| {
                    extra.push_str(&format!(
                        r#"<div style="font-size:11.5px;color:var(--text-2);margin-top:3px;">预审摘要：{}</div>"#,
                        escape_html(triage)
                    ));
                });
                when(!item.evidence_refs.is_empty(), || {
                    let ev = escape_html(&item.evidence_refs.join(" | "));
                    extra.push_str(&format!(
                        r#"<div style="font-size:11px;font-family:var(--mono);color:var(--text-3);margin-top:3px;">证据：{ev}</div>"#
                    ));
                });
                on_some(item.worktree_hint.as_deref(), |wt| {
                    extra.push_str(&format!(
                        r#"<div style="font-size:11px;font-family:var(--mono);color:var(--text-3);margin-top:3px;">Worktree：{}</div>"#,
                        escape_html(wt)
                    ));
                });
                on_some(item.rehearsal_receipt_id.as_deref(), |rcpt| {
                    extra.push_str(&format!(
                        r#"<div style="font-size:11px;font-family:var(--mono);color:var(--text-3);margin-top:3px;">彩排回执：{}</div>"#,
                        escape_html(rcpt)
                    ));
                });
                on_some(item.reject_reason.as_deref(), |reason| {
                    extra.push_str(&format!(
                        r#"<div style="font-size:11.5px;color:var(--status-danger);margin-top:3px;">拒绝原因：{}</div>"#,
                        escape_html(reason)
                    ));
                });
                let auto_checked = is_low_risk
                    && store
                        .upgrade_auto_promote_draft
                        .get(&item.request_id)
                        .copied()
                        .unwrap_or(item.auto_promote_low_risk);
                when(is_pending, || {
                    let toggle_op = format!("upgrade_ui:{esc_req}:toggle_auto_promote");
                    let box_mark = mux::mux2(auto_checked, "☑", "☐");
                    let disabled_attr = mux::mux2(is_low_risk, "", " disabled");
                    let hint = mux::mux2(
                        is_low_risk,
                        "低风险插件排练通过后自动热切",
                        "低风险插件排练通过后自动热切（仅 low_risk_plugin 可启用）",
                    );
                    extra.push_str(&format!(
                        r#"<div style="margin-top:8px;"><button type="button" role="checkbox" aria-checked="{auto_checked}" class="text-link-mini" data-bop="{toggle_op}"{disabled_attr}>{box_mark} {hint}</button></div>"#
                    ));
                });
                let approve_op = format!("upgrade:{}:approve", item.request_id);
                let reject_op = format!("upgrade:{}:reject", item.request_id);
                let auto_arg = mux::mux2(auto_checked, "true", "false");
                let mut btns = Vec::new();
                when(is_pending, || {
                    btns.push(ChipBtn::bop("批准动工", &approve_op, Some(auto_arg), true));
                    btns.push(ChipBtn {
                        danger: true,
                        ..ChipBtn::bop("拒绝", &reject_op, None, false)
                    });
                });
                let subtitle = format!("{} · {}", item.target_plugin, item.category);
                list.push_str(&render_entity_action_card(&EntityCardSpec {
                    title: &title,
                    right_html: &right_html,
                    subtitle: Some(&subtitle),
                    mono_subtitle: true,
                    extra_html: &extra,
                    btns: &btns,
                }));
            }
            list
        },
    );
    out.push_str(&inbox_html);

    // Section C: Gate 2 Cutover & Dynamic Plugin Registry
    let auto_on = store.rsi_auto_evolve_enabled;
    let auto_label = mux::mux2(
        auto_on,
        "已开启（每日 02:00 CST 自动回溯进化）",
        "已暂停（仅手动演练与审批）",
    );
    let auto_btn_lbl = mux::mux2(auto_on, "暂停自动进化", "开启自动进化");
    out.push_str(&render_sec_label_spaced(
        "C. 待上线热切审批（Gate 2）与动态插件列表",
        &format!("{} 项", store.dynamic_plugins.len()),
        12,
    ));
    out.push_str(&render_planar_group_box(&[PlanarGroupRow {
        leading_icon: Some((
            IconId::SysGear,
            mux::mux2(auto_on, DotSemantic::Normal, DotSemantic::None),
        )),
        title: format!("自主进化：{auto_label}"),
        subtitle: Some(
            "关闭时不触发每日自动回溯任务；高风险与内核插件始终需要人类在此审批 Gate 2 热切。".into(),
        ),
        trailing_text: Some(auto_btn_lbl.to_string()),
        trailing_dot: DotSemantic::None,
        action_attr: Some((
            "data-bop".into(),
            "plugin:global:set_auto_evolve".into(),
        )),
        highlighted: auto_on,
    }]));

    let plugins_html = mux::mux2_lazy(
        store.dynamic_plugins.is_empty(),
        (),
        |_| render_empty_group_notice("当前尚未注册外部动态插件"),
        |_| {
            let mut list = String::new();
            for p in &store.dynamic_plugins {
                let active_lbl = mux::mux2(
                    p.active_version.is_empty(),
                    "无",
                    p.active_version.as_str(),
                );
                let lkg_lbl = mux::mux2(p.lkg_version.is_empty(), "无", p.lkg_version.as_str());
                let health_lbl = mux::mux_opt_lazy(
                    p.sidecar_healthy,
                    |ok| mux::mux2(ok, "Sidecar 健康", "Sidecar 异常").to_string(),
                    || "按需/声明式".to_string(),
                );
                let subtitle = format!(
                    "{} · 风险 {} · 状态 {} · 生效 {active_lbl} · LKG {lkg_lbl} · {health_lbl}",
                    p.kind, p.risk_tier, p.status
                );
                let promote_ver = p
                    .staged_versions
                    .first()
                    .map(String::as_str)
                    .unwrap_or("");
                let can_promote = p.status == "ready_to_promote" && !promote_ver.is_empty();
                let can_rollback = !p.lkg_version.is_empty();
                let promote_op = format!("plugin:{}:promote", p.plugin_id);
                let rollback_op = format!("plugin:{}:rollback", p.plugin_id);
                let mut btns = Vec::new();
                btns.extend(can_promote.then(|| {
                    ChipBtn::bop("批准热切", &promote_op, Some(promote_ver), true)
                }));
                btns.extend(can_rollback.then(|| {
                    ChipBtn::bop("回滚 LKG", &rollback_op, None, false)
                }));
                list.push_str(&render_entity_action_card(&EntityCardSpec {
                    title: &p.plugin_id,
                    right_html: "",
                    subtitle: Some(&subtitle),
                    mono_subtitle: true,
                    extra_html: "",
                    btns: &btns,
                }));
            }
            list
        },
    );
    out.push_str(&plugins_html);

    out.push_str(&render_sec_label_spaced(
        "近期彩排回执（RehearsalReceipt · 内核核验）",
        &format!("{} 条", store.plugin_receipts.len()),
        12,
    ));
    let receipts_html = mux::mux2_lazy(
        store.plugin_receipts.is_empty(),
        (),
        |_| render_empty_group_notice("暂无插件彩排回执"),
        |_| {
            let rows: Vec<PlanarGroupRow> = store
                .plugin_receipts
                .iter()
                .map(|r| {
                    let dot = mux::mux2(r.passed, DotSemantic::Normal, DotSemantic::Abnormal);
                    let badge = mux::mux2(r.passed, "通过", "未通过");
                    PlanarGroupRow::static_kv(
                        format!("{}@{} · {}", r.plugin_id, r.version, badge),
                        format!(
                            "任务 {} · 崩溃 {} · 错误 {} · p95 {}ms · {}",
                            r.rehearsal_task_id, r.crash_count, r.error_count, r.latency_p95_ms, r.summary
                        ),
                        dot,
                    )
                })
                .collect();
            render_planar_group_box(&rows)
        },
    );
    out.push_str(&receipts_html);

    // Section D: Cordis Plugin Dependency Graph & Fiber Status
    let lkg_retention = store
        .cordis_graph
        .as_ref()
        .map(|g| g.lkg_retention)
        .unwrap_or(3);
    out.push_str(&render_sec_label_spaced(
        "D. Cordis 插件依赖图与 Fiber 状态",
        &format!("LKG 保留 {lkg_retention} 版本"),
        12,
    ));
    let cordis_html = mux::mux_opt_lazy(
        store.cordis_graph.as_ref(),
        |g| {
            let mut rows = Vec::new();
            let scopes_text = mux::mux2_owned(
                g.scopes.is_empty(),
                "global".to_string(),
                g.scopes.join(" / "),
            );
            rows.push(PlanarGroupRow::static_kv(
                "隔离域（Scopes）与备份策略",
                format!(
                    "Scopes: {scopes_text} · LKG Retention: 保留最近 {} 个健康版本",
                    g.lkg_retention
                ),
                DotSemantic::Normal,
            ));
            for f in &g.fibers {
                let dot = mux::priority_mux(
                    [
                        (
                            matches!(f.status.as_str(), "active" | "Active"),
                            DotSemantic::Normal,
                        ),
                        (
                            matches!(f.status.as_str(), "failed" | "Failed"),
                            DotSemantic::Abnormal,
                        ),
                    ],
                    DotSemantic::None,
                );
                let prov = mux::mux2_owned(
                    f.provides.is_empty(),
                    "无".to_string(),
                    f.provides.join(", "),
                );
                let inj = mux::mux2_owned(
                    f.injects.is_empty(),
                    "无".to_string(),
                    f.injects.join(", "),
                );
                rows.push(PlanarGroupRow::static_kv(
                    format!("Fiber {}@{} · {}", f.plugin_id, f.version, f.status),
                    format!(
                        "id={} · scope={} · provides=[{prov}] · injects=[{inj}]",
                        f.fiber_id, f.scope
                    ),
                    dot,
                ));
            }
            for s in &g.services {
                rows.push(PlanarGroupRow::static_kv(
                    format!("Service {}@{}", s.name, s.contract_version),
                    format!("provider={} · scope={}", s.provider_fiber_id, s.scope),
                    DotSemantic::Normal,
                ));
            }
            render_planar_group_box(&rows)
        },
        || render_empty_group_notice("尚未获取到 Cordis 插件依赖图（将在连接守护进程后自动刷新）"),
    );
    out.push_str(&cordis_html);

    // Section E: Passive Bedrock Health monitoring
    out.push_str(&render_sec_label_spaced(
        "E. 基座长期被动监测（Bedrock Health）",
        "只读观测 · 零自动改码",
        12,
    ));
    let health_html = mux::mux_opt_lazy(
        store.bedrock_health.as_ref(),
        |h| {
            let status_lbl = mux::mux2(h.healthy, "健康", "存在异常");
            let status_dot = mux::mux2(h.healthy, DotSemantic::Normal, DotSemantic::Abnormal);
            let version_lbl = h
                .sealed_bedrock_version
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("未封存 / 未知");
            let mut rows = vec![
                PlanarGroupRow::static_kv(
                    "封存基座版本与健康状态",
                    format!("{version_lbl} · {status_lbl} · 采样时间戳 {}", h.captured_at_ms),
                    status_dot,
                ),
                PlanarGroupRow::static_kv(
                    "KV-Cache 前缀命中率",
                    format!("{:.1}%", h.kv_cache_prefix_hit_rate_pct),
                    DotSemantic::Normal,
                ),
                PlanarGroupRow::static_kv(
                    "上下文压缩触发次数",
                    format!("{} 次", h.compaction_trigger_count),
                    DotSemantic::None,
                ),
                PlanarGroupRow::static_kv(
                    "推理停滞 / 超时次数",
                    format!("{} 次", h.turn_stall_or_timeout_count),
                    mux::mux2(
                        h.turn_stall_or_timeout_count > 0,
                        DotSemantic::Abnormal,
                        DotSemantic::Normal,
                    ),
                ),
                PlanarGroupRow::static_kv(
                    "启动恢复隔离毒丸数",
                    format!("{} 项", h.boot_recovery_quarantine_count),
                    mux::mux2(
                        h.boot_recovery_quarantine_count > 0,
                        DotSemantic::Abnormal,
                        DotSemantic::Normal,
                    ),
                ),
                PlanarGroupRow::static_kv(
                    "租约 Epoch 冲突次数",
                    format!("{} 次", h.lease_epoch_conflict_count),
                    mux::mux2(
                        h.lease_epoch_conflict_count > 0,
                        DotSemantic::Abnormal,
                        DotSemantic::Normal,
                    ),
                ),
                PlanarGroupRow::static_kv(
                    "观察期动态插件数",
                    format!("{} 个", h.observing_plugins_count),
                    DotSemantic::None,
                ),
            ];
            let anomaly_summary = mux::mux2_owned(
                h.anomalies.is_empty(),
                "无活跃异常".to_string(),
                h.anomalies.join(" | "),
            );
            rows.push(PlanarGroupRow::static_kv(
                "异常明细",
                anomaly_summary,
                mux::mux2(
                    h.anomalies.is_empty(),
                    DotSemantic::Normal,
                    DotSemantic::Abnormal,
                ),
            ));
            let esc_status = escape_html(status_lbl);
            let status_pill_cls = mux::mux2(h.healthy, "is-ok", "is-warn");
            format!(
                r#"<div class="group-box" style="padding:8px 12px;margin-bottom:6px;display:flex;align-items:center;justify-content:space-between;gap:8px;"><span class="pill-tag {status_pill_cls}">{esc_status}</span><button type="button" class="text-link-mini" data-bop="runtime:global:refresh_bedrock">刷新健康与参数</button></div>{}"#,
                render_planar_group_box(&rows)
            )
        },
        || {
            format!(
                r#"{}<div class="group-box" style="padding:8px 12px;margin-top:6px;display:flex;justify-content:flex-end;"><button type="button" class="text-link-mini" data-bop="runtime:global:refresh_bedrock">拉取基座健康快照</button></div>"#,
                render_empty_group_notice("尚未获取到基座健康快照（只读被动监测）")
            )
        },
    );
    out.push_str(&health_html);

    // Section F: Hot-reloadable BedrockTunables editor
    out.push_str(&render_sec_label_spaced(
        "F. 基座可配置参数（BedrockTunables · 免重启热加载）",
        "runtime-settings.json",
        12,
    ));
    let esc_tunables = escape_html(&store.bedrock_tunables_json);
    out.push_str(&format!(
        r#"<div class="group-box" style="margin-top:6px;"><div class="mono-field-row"><div class="v2-form-stack"><div class="v2-form-field"><label class="v2-form-label" for="input-bedrock-tunables">BedrockTunables JSON（context / turnLoop / pluginHost / storageAndBoot）</label><textarea id="input-bedrock-tunables" class="mono-input" rows="8" style="margin-top:4px;font-family:var(--mono);font-size:11.5px;line-height:1.45;resize:vertical;min-height:120px;" placeholder="{{\"context\":{{}},\"turnLoop\":{{}},\"pluginHost\":{{}},\"storageAndBoot\":{{}}}}" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false">{esc_tunables}</textarea></div><div class="v2-form-hint">修改数值阈值后直接热更新内存态，无需重新编译或重启封存的 Bedrock 二进制。</div><div class="v2-form-actions"><button type="button" class="mini-pill-action" data-bop-form="runtime-set-bedrock-tunables" style="background:var(--text);color:var(--bg);font-weight:650;">热更新基座参数</button><button type="button" class="mini-pill-action" data-bop="runtime:global:reload_settings">从磁盘热重载</button></div></div></div></div>"#
    ));
    out
}

fn render_ota_sub_tab(store: &UiV2AppStore) -> String {
    let staged_label = store
        .remote_flags
        .ota_staged_version
        .as_deref()
        .unwrap_or("无待切换版本");
    let has_staged = store.remote_flags.ota_staged_version.is_some();
    let mut ota_rows = Vec::new();
    ota_rows.extend(supports_client_app_ota(&store.bootstrap).then(|| {
        let trailing = store
            .bootstrap
            .app_version_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|v| format!("当前 {v} · 检查升级 ›"))
            .unwrap_or_else(|| "检查升级 ›".to_string());
        PlanarGroupRow::interactive(
            Some((IconId::SysOta, DotSemantic::Normal)),
            "App 客户端升级检查",
            Some("检查最新 APK 安装包并下载升级".into()),
            trailing,
            "data-ui-act",
            "client-check-update",
        )
    }));
    ota_rows.extend([
        PlanarGroupRow::static_kv(
            "当前运行守护进程版本",
            store.remote_flags.active_daemon_version.clone(),
            DotSemantic::Normal,
        ),
        PlanarGroupRow {
            leading_icon: Some((
                IconId::SysOta,
                mux::mux2(has_staged, DotSemantic::Normal, DotSemantic::None),
            )),
            title: format!("待生效热更新包：{staged_label}"),
            subtitle: Some("无暴力重启 · 确认后原子切换并重启守护进程".into()),
            trailing_text: Some(
                mux::mux2(has_staged, "确认更新重启 ›", "已是最新").into(),
            ),
            trailing_dot: DotSemantic::None,
            action_attr: mux::mux2_owned(
                has_staged,
                Some(("data-remote-flag".into(), "apply_ota".into())),
                None,
            ),
            highlighted: has_staged,
        },
        PlanarGroupRow::static_kv(
            format!("双备份灾备 ({})", store.remote_flags.lkg_backup_version),
            "CLI: humanagent-rs daemon rollback",
            DotSemantic::Normal,
        ),
    ]);
    render_planar_group_box(&ota_rows)
}

fn render_server_sub_tab(store: &UiV2AppStore, sub: &str) -> String {
    mux::mux2_lazy(
        sub == "providers",
        (),
        |_| {
            let mut out = String::new();
            render_providers_sub_tab(store, &mut out);
            out
        },
        |_| {
            mux::mux2_lazy(
                sub == "mcp",
                (),
                |_| {
                    render_mcp_picker_chip(
                        &store.mcp_servers,
                        &store.mcp_candidates,
                        &store.selected_mcp_servers,
                        true,
                    )
                },
                |_| {
                    mux::mux2_lazy(
                        sub == "channels",
                        (),
                        |_| render_channels_sub_tab(store),
                        |_| {
                            mux::mux2_lazy(
                                sub == "safety",
                                (),
                                |_| render_safety_sub_tab(store),
                                |_| {
                                    mux::mux2_lazy(
                                        sub == "ota",
                                        (),
                                        |_| render_ota_sub_tab(store),
                                        |_| {
                                            mux::mux2_lazy(
                                                sub == "mobile" && is_connected_to_local_android(store),
                                                (),
                                                |_| render_mobile_capabilities_sub_tab(store),
                                                |_| String::new(),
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
}

fn render_android_storage_policy_section(store: &UiV2AppStore) -> String {
    let pol = &store.android_storage_policy;
    let perm_dot = mux::mux2(pol.permission_granted, DotSemantic::Normal, DotSemantic::Abnormal);
    let perm_txt = mux::mux2(
        pol.permission_granted,
        "已授权所有文件访问",
        "未授权 · 点击申请",
    );
    let ro_dot = mux::mux2(pol.read_only_by_default, DotSemantic::Normal, DotSemantic::Abnormal);
    let ro_txt = mux::mux2(
        pol.read_only_by_default,
        "默认只读（开启）",
        "已允许外部写入",
    );
    let rows = vec![
        PlanarGroupRow {
            leading_icon: Some((IconId::ToolGuard, perm_dot)),
            title: "外部存储访问权限".into(),
            subtitle: Some(
                mux::mux2(
                    pol.download_readable,
                    "下载目录可读 · 系统应用私有目录默认受保护",
                    "需授予全部文件访问权限后才能读写共享目录",
                )
                .into(),
            ),
            trailing_text: Some(perm_txt.into()),
            trailing_dot: perm_dot,
            action_attr: Some((
                "data-bop".into(),
                "android:local:request_storage_permission".into(),
            )),
            highlighted: !pol.permission_granted,
        },
        PlanarGroupRow {
            leading_icon: Some((IconId::ToolGuard, ro_dot)),
            title: "外部存储默认只读保护".into(),
            subtitle: Some("仅写入目录白名单内路径允许修改，系统目录默认拒绝".into()),
            trailing_text: Some(ro_txt.into()),
            trailing_dot: ro_dot,
            action_attr: Some(("data-bop".into(), "android:local:toggle_storage_ro".into())),
            highlighted: false,
        },
    ];
    let mut allowlist_html = String::new();
    for dir in &pol.writable_allowlist {
        let dir_esc = escape_html(dir);
        allowlist_html.push_str(&format!(
            r#"<button type="button" class="group-item" data-bop="android:local:remove_storage_allowlist" data-bop-arg1="{dir_esc}"><div style="min-width:0;"><div style="font-weight:550;font-family:var(--mono);font-size:12px;">{dir_esc}</div><div style="font-size:11.5px;color:var(--text-3);margin-top:2px;">已授权可写目录</div></div><span style="font-size:12px;color:var(--text);flex-shrink:0;">移除 ×</span></button>"#
        ));
    }
    let mut out = render_sec_label(
        &format!(
            "外部存储与写入目录白名单（已授权 {} 项）",
            pol.writable_allowlist.len()
        ),
        "存储保护",
    );
    out.push_str(&render_planar_group_box(&rows));
    out.push_str(&mux::mux2_owned(
        allowlist_html.is_empty(),
        String::new(),
        format!(r#"<div class="group-box" style="margin-top:6px;">{allowlist_html}</div>"#),
    ));
    out.push_str(
        r#"<div class="group-box"><div class="mono-field-row"><div class="v2-form-stack"><div class="v2-form-field"><label class="v2-form-label" for="input-android-allowlist-dir"><span>添加可写白名单目录</span><button type="button" class="text-link-mini" data-bop="android:local:refresh_storage_policy">刷新策略</button></label><input type="text" id="input-android-allowlist-dir" class="mono-input" style="margin-top:0;" placeholder="/storage/emulated/0/Documents" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false" /></div><div class="v2-form-actions"><button type="button" class="mini-pill-action" data-bop-form="android-storage-allowlist-add" style="background:var(--text);color:var(--bg);font-weight:650;">授权目录</button><button type="button" class="mini-pill-action" data-android-cmd="pickExternalFolder">+ 系统选择目录挂载</button><button type="button" class="mini-pill-action" data-android-cmd="openFileBrowser" data-android-tab="storage">存储空间与清理</button></div></div></div></div>"#,
    );
    out
}

#[derive(Debug, Clone, Copy)]
struct SandboxStatusBadgeRule {
    installed: bool,
    enabled: bool,
    label: &'static str,
    dot_cls: &'static str,
    toggle_label: &'static str,
}

// @table:decisions object=UiV2SandboxStatusBadge kind=sandbox_status_badge module=dual_layer_settings_chip
const SANDBOX_STATUS_BADGE_TABLE: &[SandboxStatusBadgeRule] = &[
    SandboxStatusBadgeRule {
        installed: false,
        enabled: false,
        label: "未安装",
        dot_cls: "status-dot is-muted",
        toggle_label: "启用",
    },
    SandboxStatusBadgeRule {
        installed: false,
        enabled: true,
        label: "未安装",
        dot_cls: "status-dot is-muted",
        toggle_label: "启用",
    },
    SandboxStatusBadgeRule {
        installed: true,
        enabled: false,
        label: "已就绪（未启用）",
        dot_cls: "status-dot is-warn",
        toggle_label: "启用",
    },
    SandboxStatusBadgeRule {
        installed: true,
        enabled: true,
        label: "运行中",
        dot_cls: "status-dot is-ok",
        toggle_label: "停用",
    },
];

fn sandbox_status_badge(installed: bool, enabled: bool) -> &'static SandboxStatusBadgeRule {
    appsdk_table_engine::find_rule(SANDBOX_STATUS_BADGE_TABLE, |r| {
        r.installed == installed && r.enabled == enabled
    })
    .ok()
    .flatten()
    .unwrap_or(&SANDBOX_STATUS_BADGE_TABLE[0])
}

fn render_proot_sandbox_card(store: &UiV2AppStore) -> String {
    let sb = &store.sandbox_state;
    let badge = sandbox_status_badge(sb.installed, sb.enabled);
    let alpine_lbl = mux::mux2_lazy(
        !sb.alpine_version.is_empty(),
        (),
        |_| format!("Alpine {}", escape_html(&sb.alpine_version)),
        |_| "Alpine aarch64".to_string(),
    );
    let shell_mode_esc = escape_html(&sb.shell_mode);
    let ro_esc = escape_html(&sb.ro_enforcement);
    let exec_mode_esc = escape_html(&sb.execution_mode);

    let mut mounts_html = String::new();
    for m in &sb.bind_mounts {
        let mode_tag = mux::mux2(m.read_only, "RO", "RW");
        mounts_html.push_str(&format!(
            r#"<div style="font-family:var(--mono);font-size:10.5px;color:var(--text-3);margin-top:2px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">{} → {} [{mode_tag}]</div>"#,
            escape_html(&m.host_path),
            escape_html(&m.guest_path),
        ));
    }
    let mounts_summary = mux::mux2_lazy(
        mounts_html.is_empty(),
        (),
        |_| r#"<div style="font-size:11px;color:var(--text-3);margin-top:4px;">默认挂载：/workspace [RW] · /mnt/sdcard [RO]</div>"#.to_string(),
        |_| mounts_html,
    );

    let err_html = mux::mux2_lazy(
        !sb.last_error.is_empty(),
        (),
        |_| {
            format!(
                r#"<div style="margin-top:6px;padding:6px 8px;border-radius:6px;background:color-mix(in srgb, var(--status-danger) 14%, transparent);color:var(--status-danger);font-family:var(--mono);font-size:10.5px;word-break:break-word;">{}</div>"#,
                escape_html(&sb.last_error)
            )
        },
        |_| String::new(),
    );

    let toggle_btn = mux::mux2_lazy(
        sb.installed,
        (),
        |_| {
            format!(
                r#"<button type="button" class="mini-pill-action" data-bop="sandbox:local:toggle">{}</button><button type="button" class="mini-pill-action" data-bop="sandbox:local:uninstall">卸载</button>"#,
                badge.toggle_label
            )
        },
        |_| String::new(),
    );
    let install_lbl = mux::mux2(sb.installed, "重装 Alpine", "安装 Alpine");
    let cmd_esc = escape_html(&sb.last_command);
    let run_lbl = mux::mux2(sb.exec_in_flight, "执行中...", "运行");

    let exec_output_html = sb.last_exec.as_ref().map_or_else(String::new, |ex| {
        let code_txt = ex
            .exit_code
            .map_or_else(|| "?".to_string(), |c| c.to_string());
        let dur_txt = ex
            .duration_ms
            .map_or_else(String::new, |ms| format!(" · {ms}ms"));
        let status_color = mux::mux2(ex.ok, "var(--status-success)", "var(--status-danger)");
        let fb_tag = mux::mux2(ex.fallback, " (fallback)", "");
        let stdout_html = mux::mux2_lazy(
            !ex.stdout.is_empty(),
            (),
            |_| {
                format!(
                    r#"<pre style="margin:6px 0 0;padding:6px 8px;border-radius:6px;background:color-mix(in srgb, var(--overlay) 40%, transparent);font-family:var(--mono);font-size:11px;white-space:pre-wrap;word-break:break-word;max-height:140px;overflow:auto;">{}</pre>"#,
                    escape_html(&ex.stdout)
                )
            },
            |_| String::new(),
        );
        let stderr_html = mux::mux2_lazy(
            !ex.stderr.is_empty(),
            (),
            |_| {
                format!(
                    r#"<pre style="margin:6px 0 0;padding:6px 8px;border-radius:6px;background:color-mix(in srgb, var(--status-danger) 14%, transparent);color:var(--status-danger);font-family:var(--mono);font-size:11px;white-space:pre-wrap;word-break:break-word;max-height:100px;overflow:auto;">{}</pre>"#,
                    escape_html(&ex.stderr)
                )
            },
            |_| String::new(),
        );
        format!(
            r#"<div style="margin-top:8px;padding-top:6px;border-top:1px solid var(--edge);"><div style="font-family:var(--mono);font-size:11px;color:{status_color};">shell={}{fb_tag} · exit={code_txt}{dur_txt}</div>{stdout_html}{stderr_html}</div>"#,
            escape_html(&ex.shell_mode)
        )
    });

    let mut mirror_pills = String::new();
    let active_mirror = sb.mirror_id.trim();
    for (mirror_key, mirror_label) in [
        ("official", "官方"),
        ("tsinghua", "清华"),
        ("ustc", "中科大"),
        ("aliyun", "阿里云"),
    ] {
        let is_act = active_mirror == mirror_key || (active_mirror.is_empty() && mirror_key == "official");
        let act_cls = mux::mux2(is_act, " is-active", "");
        let act_aria = mux::mux2(is_act, "true", "false");
        mirror_pills.push_str(&format!(
            r#"<button type="button" class="mini-pill-action ha-mirror-pill{act_cls}" aria-pressed="{act_aria}" data-android-cmd="setSandboxMirror" data-android-mirror="{mirror_key}">{mirror_label}</button>"#
        ));
    }

    let exec_zh = mux::mux2(sb.installed, "独立沙箱环境", "系统默认终端");
    let ro_zh = mux::mux2(sb.ro_enforcement.contains("policy"), "受写入策略保护", "标准目录权限");
    let mut out = render_sec_label("本地 Linux 环境", badge.label);
    out.push_str(&format!(
        r#"<div class="group-box"><div class="mono-field-row"><div style="display:flex;justify-content:space-between;align-items:center;gap:8px;font-size:11.5px;"><span style="display:inline-flex;align-items:center;gap:6px;min-width:0;"><span class="{}"></span><strong style="font-size:12px;">{}</strong><span style="color:var(--text-3);font-family:var(--mono);">{alpine_lbl}</span></span><button type="button" class="text-link-mini" data-bop="sandbox:local:refresh_status">刷新</button></div><div style="margin-top:4px;font-size:11px;color:var(--text-3);">运行方式：{exec_zh} · {ro_zh}</div>{mounts_summary}{err_html}<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;"><button type="button" class="mini-pill-action" data-bop="sandbox:local:install">{install_lbl}</button>{toggle_btn}<button type="button" class="mini-pill-action" data-android-cmd="resetSandbox">重置沙箱</button></div><div class="ha-mirror-row"><span class="ha-mirror-label">软件源镜像</span><div class="ha-mirror-pills">{mirror_pills}</div></div><details class="v2-diag-details"><summary>技术诊断</summary><div class="v2-diag-line">shellMode={shell_mode_esc} · exec={exec_mode_esc} · ro={ro_esc}</div></details></div></div>"#,
        badge.dot_cls,
        badge.label,
    ));
    let exec_details_open = mux::mux2(
        sb.exec_in_flight || sb.last_exec.is_some(),
        " open",
        "",
    );
    out.push_str(&format!(
        r#"<details class="group-box"{exec_details_open} style="margin-top:6px;"><summary style="cursor:pointer;padding:10px 12px;font-size:12px;color:var(--text-2);">高级：在本地 Linux 环境内执行命令</summary><div class="mono-field-row"><div class="v2-form-stack"><div class="v2-form-field"><label class="v2-form-label" for="input-sandbox-exec-cmd">命令</label><input type="text" id="input-sandbox-exec-cmd" class="mono-input" style="margin-top:0;font-family:var(--mono);" value="{cmd_esc}" placeholder="输入命令（如 uname -a）" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false" /></div><div class="v2-form-actions"><button type="button" class="mini-pill-action" data-bop-form="sandbox-exec" style="background:var(--text);color:var(--bg);font-weight:650;">{run_lbl}</button></div>{exec_output_html}</div></div></details>"#
    ));
    out
}

fn zterm_mode_badge(mode: ZTermAuthMode) -> (&'static str, DotSemantic) {
    let is_relay = mode == ZTermAuthMode::StandaloneRelay;
    let is_daemon = mode == ZTermAuthMode::Daemon;
    let label = mux::mux2(
        is_relay,
        "中继已登录",
        mux::mux2(is_daemon, "本机已连接", "未登录"),
    );
    let dot = mux::mux2(
        is_relay || is_daemon,
        DotSemantic::Normal,
        DotSemantic::Abnormal,
    );
    (label, dot)
}

fn render_zterm_remote_card(store: &UiV2AppStore) -> String {
    let zt = &store.zterm_state;
    let (badge_label, badge_dot) = zterm_mode_badge(zt.auth_mode);
    let badge_cls = mux::mux2(
        badge_dot == DotSemantic::Normal,
        "status-dot is-ok",
        "status-dot is-warn",
    );
    let mut out = render_sec_label("跨机账号与远端机器（ZTerm）", badge_label);
    let auth_err_html = mux::mux2_lazy(
        !zt.auth_error.is_empty(),
        (),
        |_| {
            format!(
                r#"<div style="font-size:11.5px;color:var(--status-danger);margin-top:6px;">{}</div>"#,
                escape_html(&zt.auth_error)
            )
        },
        |_| String::new(),
    );
    let logged_out_body = || {
        let relay_esc = escape_html(&zt.relay_base_url);
        let user_esc = escape_html(&zt.username);
        format!(
            r#"<details class="group-box"><summary style="cursor:pointer;padding:10px 12px;display:flex;align-items:center;justify-content:space-between;font-size:12px;"><span style="display:inline-flex;align-items:center;gap:6px;"><span class="{badge_cls}"></span><span>ZTerm 跨机账号 · 未登录</span></span><span style="color:var(--text-2);">点击登录 ›</span></summary><div class="mono-field-row"><div class="v2-form-stack"><div class="v2-form-field"><label class="v2-form-label" for="input-zterm-relay-url">中继地址（可选）</label><input type="url" inputmode="url" autocapitalize="off" autocorrect="off" spellcheck="false" id="input-zterm-relay-url" class="mono-input" style="margin-top:0;" value="{relay_esc}" placeholder="https://relay.codewhisper.cc:18443/relay" autocomplete="off" /></div><div class="v2-form-grid-2"><div class="v2-form-field"><label class="v2-form-label" for="input-zterm-username">ZTerm 用户名</label><input type="text" id="input-zterm-username" class="mono-input" style="margin-top:0;" value="{user_esc}" placeholder="用户名" autocomplete="username" autocapitalize="off" autocorrect="off" spellcheck="false" /></div><div class="v2-form-field"><label class="v2-form-label" for="input-zterm-password">密码</label><input type="password" id="input-zterm-password" class="mono-input" style="margin-top:0;" placeholder="密码" autocomplete="current-password" /></div></div>{auth_err_html}<div class="v2-form-actions" style="justify-content:space-between;"><button type="button" class="text-link-mini" data-bop="zterm:local:refresh">刷新状态</button><button type="button" class="mini-pill-action" data-bop-form="zterm-login" style="background:var(--text);color:var(--bg);font-weight:650;">登录 ZTerm</button></div></div></div></details>"#
        )
    };
    let logged_in_body = || {
        let user_lbl = mux::mux2_lazy(
            !zt.username.is_empty(),
            (),
            |_| escape_html(&zt.username),
            |_| "已登录".to_string(),
        );
        let online_count = zt.machines.iter().filter(|m| m.online).count();
        let header_html = format!(
            r#"<div class="group-box"><div class="mono-field-row"><div style="display:flex;justify-content:space-between;align-items:center;gap:8px;font-size:12px;"><span style="display:inline-flex;align-items:center;gap:6px;min-width:0;"><span class="{badge_cls}"></span><strong style="font-size:12px;">ZTerm</strong><span style="color:var(--text-3);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">{user_lbl} · 在线 {online_count}/{}</span></span><span style="display:inline-flex;gap:8px;flex-shrink:0;"><button type="button" class="text-link-mini" data-bop="zterm:local:refresh">刷新</button><button type="button" class="text-link-mini" data-bop="zterm:local:logout">退出</button></span></div></div></div>"#,
            zt.machines.len()
        );
        let machine_rows: String = zt
            .machines
            .iter()
            .map(|m| {
                let is_sel = !zt.selected_device_id.is_empty()
                    && zt.selected_device_id == m.device_id;
                let dot_cls = mux::mux2(m.online, "status-dot is-ok", "status-dot is-muted");
                let sel_style = mux::mux2(
                    is_sel,
                    "border:1px solid var(--text);background:color-mix(in srgb, var(--text) 6%, transparent);",
                    "",
                );
                let id_esc = escape_html(&m.device_id);
                let name_esc = escape_html(&m.device_name);
                let plat_lbl = mux::mux2_lazy(
                    !m.platform.is_empty(),
                    (),
                    |_| escape_html(&m.platform),
                    |_| escape_html(&m.shell_kind),
                );
                let ep_lbl = mux::mux2_lazy(
                    !m.endpoint_url.is_empty(),
                    (),
                    |_| format!(" · {}", escape_html(&m.endpoint_url)),
                    |_| String::new(),
                );
                let tag_txt = mux::mux2(is_sel, "已选", mux::mux2(m.online, "在线", "离线"));
                format!(
                    r#"<button type="button" class="group-item" style="{sel_style}" data-bop="zterm:{id_esc}:select_target"><div style="min-width:0;text-align:left;"><div style="display:flex;align-items:center;gap:6px;font-weight:550;font-size:12px;"><span class="{dot_cls}"></span><span>{name_esc}</span><span style="font-family:var(--mono);font-size:11px;color:var(--text-3);">{id_esc}</span></div><div style="font-size:11px;color:var(--text-3);margin-top:2px;font-family:var(--mono);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">{plat_lbl}{ep_lbl}</div></div><span style="font-size:11.5px;color:var(--text-2);flex-shrink:0;">{tag_txt}</span></button>"#
                )
            })
            .collect();
        let machines_box = mux::mux2_lazy(
            machine_rows.is_empty(),
            (),
            |_| {
                r#"<div class="group-box" style="margin-top:6px;"><div class="mono-field-row" style="font-size:11.5px;color:var(--text-3);">暂无可用远端机器，点击「刷新」重试</div></div>"#
                    .to_string()
            },
            |_| {
                format!(
                    r#"<div class="group-box" style="margin-top:6px;"><div class="mono-field-row" style="font-size:11px;color:var(--text-3);padding-bottom:2px;">目标机器（在线 {online_count} / {}）</div>{machine_rows}</div>"#,
                    zt.machines.len()
                )
            },
        );
        let cmd_esc = escape_html(&zt.last_command);
        let sel_lbl = mux::mux2_lazy(
            !zt.selected_device_id.is_empty(),
            (),
            |_| escape_html(&zt.selected_device_id),
            |_| "未选择目标".to_string(),
        );
        let run_lbl = mux::mux2(zt.exec_in_flight, "执行中...", "执行");
        let exec_output_html = zt.last_exec.as_ref().map_or_else(String::new, |ex| {
            let code_txt = ex
                .exit_code
                .map_or_else(|| "?".to_string(), |c| c.to_string());
            let route_txt = mux::mux2_lazy(
                !ex.route_used.is_empty(),
                (),
                |_| format!(" · route={}", escape_html(&ex.route_used)),
                |_| String::new(),
            );
            let dur_txt = ex
                .duration_ms
                .map_or_else(String::new, |ms| format!(" · {ms}ms"));
            let status_color = mux::mux2(ex.ok, "var(--status-success)", "var(--status-danger)");
            let stdout_html = mux::mux2_lazy(
                !ex.stdout.is_empty(),
                (),
                |_| {
                    format!(
                        r#"<pre style="margin:6px 0 0;padding:6px 8px;border-radius:6px;background:color-mix(in srgb, var(--overlay) 40%, transparent);font-family:var(--mono);font-size:11px;white-space:pre-wrap;word-break:break-word;max-height:160px;overflow:auto;">{}</pre>"#,
                        escape_html(&ex.stdout)
                    )
                },
                |_| String::new(),
            );
            let stderr_html = mux::mux2_lazy(
                !ex.stderr.is_empty(),
                (),
                |_| {
                    format!(
                        r#"<pre style="margin:6px 0 0;padding:6px 8px;border-radius:6px;background:color-mix(in srgb, var(--status-danger) 14%, transparent);color:var(--status-danger);font-family:var(--mono);font-size:11px;white-space:pre-wrap;word-break:break-word;max-height:120px;overflow:auto;">{}</pre>"#,
                        escape_html(&ex.stderr)
                    )
                },
                |_| String::new(),
            );
            let msg_html = mux::mux2_lazy(
                !ex.message.is_empty(),
                (),
                |_| {
                    format!(
                        r#"<div style="margin-top:4px;font-size:11px;color:var(--text-3);">{}</div>"#,
                        escape_html(&ex.message)
                    )
                },
                |_| String::new(),
            );
            format!(
                r#"<div style="margin-top:8px;padding-top:6px;border-top:1px solid var(--edge);"><div style="font-family:var(--mono);font-size:11px;color:{status_color};">{} · exit={code_txt}{route_txt}{dur_txt}</div>{stdout_html}{stderr_html}{msg_html}</div>"#,
                escape_html(&ex.device)
            )
        });
        let exec_box = format!(
            r#"<details class="group-box" style="margin-top:6px;"><summary style="cursor:pointer;padding:10px 12px;font-size:12px;color:var(--text-2);">高级：远端快速执行命令</summary><div class="mono-field-row"><div class="v2-form-stack"><div class="v2-form-field"><label class="v2-form-label" for="input-zterm-exec-cmd"><span>命令</span><span style="font-family:var(--mono);color:var(--text-muted);">{sel_lbl}</span></label><input type="text" id="input-zterm-exec-cmd" class="mono-input" style="margin-top:0;font-family:var(--mono);" value="{cmd_esc}" placeholder="输入命令（如 uname -a）" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false" /></div><div class="v2-form-actions"><button type="button" class="mini-pill-action" data-bop-form="zterm-exec" style="background:var(--text);color:var(--bg);font-weight:650;">{run_lbl}</button></div>{exec_output_html}</div></div></details>"#
        );
        format!(
            r#"<details class="group-box"><summary style="cursor:pointer;padding:10px 12px;display:flex;align-items:center;justify-content:space-between;gap:8px;font-size:12px;"><span style="display:inline-flex;align-items:center;gap:6px;min-width:0;"><span class="{badge_cls}"></span><span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">ZTerm 跨机账号 · {user_lbl}（在线 {online_count}/{}）</span></span><span style="color:var(--text-2);flex-shrink:0;">展开管理 ›</span></summary><div style="padding:0 8px 8px;">{header_html}{machines_box}{exec_box}</div></details>"#,
            zt.machines.len(),
        )
    };
    out.push_str(&mux::mux2_lazy(
        zt.logged_in,
        (),
        |_| logged_in_body(),
        |_| logged_out_body(),
    ));
    out
}

#[derive(Debug, Clone, Copy)]
struct VScreenChannelBadgeRule {
    key: &'static str,
    label: &'static str,
    css_cls: &'static str,
}

// @table:decisions object=UiV2VScreenChannelBadge kind=vscreen_channel_badge module=dual_layer_settings_chip
const VSCREEN_CHANNEL_BADGE_TABLE: &[VScreenChannelBadgeRule] = &[
    VScreenChannelBadgeRule { key: "root", label: "Root", css_cls: "status-dot is-ok" },
    VScreenChannelBadgeRule { key: "shizuku_adb", label: "Shizuku+ADB", css_cls: "status-dot is-ok" },
    VScreenChannelBadgeRule { key: "accessibility", label: "无障碍模式", css_cls: "status-dot is-warn" },
    VScreenChannelBadgeRule { key: "inactive", label: "未激活", css_cls: "status-dot is-muted" },
];

fn vscreen_channel_badge(channel: &str) -> &'static VScreenChannelBadgeRule {
    let ch = channel.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(VSCREEN_CHANNEL_BADGE_TABLE, |r| r.key == ch.as_str())
        .ok()
        .flatten()
        .unwrap_or(&VSCREEN_CHANNEL_BADGE_TABLE[3])
}

fn render_vscreen_security_card(store: &UiV2AppStore) -> String {
    let vs = &store.vscreen_state;
    let badge = vscreen_channel_badge(&vs.channel);
    let is_spare = vs.security_mode == MobileDeviceSecurityMode::SpareUnattended;
    let mode_title = mux::mux2(
        is_spare,
        "备用机无人值守托管",
        "主力机分级确认",
    );
    let mode_sub = mux::mux2(
        is_spare,
        "标准应用可后台托管，支付/锁屏/重置仍禁止",
        "敏感操作需人工确认，后台虚拟屏运行时显示提示",
    );
    let mode_badge = mux::mux2(is_spare, "备用机模式", "主力机模式");
    let mode_dot = mux::mux2(is_spare, DotSemantic::Normal, DotSemantic::None);

    let d0_lbl = mux::mux2_lazy(
        !vs.display0_package.is_empty(),
        (),
        |_| escape_html(&vs.display0_package),
        |_| "未知 / 桌面".to_string(),
    );
    let active_did_txt = vs
        .active_display_id
        .map_or_else(|| "无".to_string(), |id| format!("#{id}"));
    let rows = [
        PlanarGroupRow {
            leading_icon: Some((IconId::ToolGuard, mode_dot)),
            title: mode_title.into(),
            subtitle: Some(mode_sub.into()),
            trailing_text: Some(mode_badge.into()),
            trailing_dot: mode_dot,
            action_attr: Some(("data-bop".into(), "vscreen:local:toggle_security_mode".into())),
            highlighted: false,
        },
    ];

    let mut out = render_sec_label("手机控制与后台虚拟屏", badge.label);
    out.push_str(&render_planar_group_box(&rows));

    let status_header = format!(
        r#"<div class="group-box" style="margin-top:6px;"><div class="mono-field-row"><div style="display:flex;justify-content:space-between;align-items:center;gap:8px;font-size:11.5px;"><span style="display:inline-flex;align-items:center;gap:6px;"><span class="{}"></span><strong style="font-size:12px;">{}</strong><span style="color:var(--text-3);">虚拟屏 {} 个 · 当前 {active_did_txt}</span></span><button type="button" class="text-link-mini" data-bop="vscreen:local:refresh_status">刷新</button></div><div style="margin-top:4px;font-size:11px;color:var(--text-3);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">前台应用：{d0_lbl}</div><details class="v2-diag-details"><summary>技术诊断</summary><div class="v2-diag-line">displays={} · active={active_did_txt}</div></details></div></div>"#,
        badge.css_cls,
        badge.label,
        vs.active_displays.len(),
        vs.active_displays.len(),
    );
    out.push_str(&status_header);

    let local_sel = vs.target_device.trim().is_empty();
    let local_style = mux::mux2(
        local_sel,
        "border:1px solid var(--text);background:color-mix(in srgb, var(--text) 8%, transparent);",
        "",
    );
    let mut target_pills = format!(
        r#"<button type="button" class="mini-pill-action" style="{local_style}" data-bop="vscreen:local:select_target">本机</button>"#
    );
    for m in store.zterm_state.machines.iter().filter(|m| m.online && !m.is_local) {
        let is_sel = vs.target_device == m.device_id;
        let sel_style = mux::mux2(
            is_sel,
            "border:1px solid var(--text);background:color-mix(in srgb, var(--text) 8%, transparent);",
            "",
        );
        let id_esc = escape_html(&m.device_id);
        let name_esc = escape_html(&m.device_name);
        target_pills.push_str(&format!(
            r#"<button type="button" class="mini-pill-action" style="{sel_style}" data-bop="vscreen:{id_esc}:select_target">{name_esc}</button>"#
        ));
    }
    out.push_str(&format!(
        r#"<div class="group-box" style="margin-top:6px;"><div class="mono-field-row"><div style="font-size:11px;color:var(--text-3);margin-bottom:4px;">控制目标</div><div style="display:flex;flex-wrap:wrap;gap:6px;">{target_pills}</div></div></div>"#
    ));

    let has_banner = vs.conflict_paused || !vs.blocked_reason.is_empty() || !vs.last_error.is_empty();
    out.push_str(&mux::mux2_lazy(
        has_banner,
        (),
        |_| {
            let is_conflict = vs.conflict_paused;
            let banner_color = mux::mux2(is_conflict, "var(--status-warning)", "var(--status-danger)");
            let banner_bg = mux::mux2(
                is_conflict,
                "color-mix(in srgb, var(--status-warning) 14%, transparent)",
                "color-mix(in srgb, var(--status-danger) 14%, transparent)",
            );
            let title = mux::mux2(
                is_conflict,
                "冲突暂停：前台正在使用目标应用",
                mux::mux2(vs.requires_human, "安全暂停：等待人工确认", "安全策略 / 虚拟屏阻断"),
            );
            let detail = mux::mux2_lazy(
                !vs.blocked_reason.is_empty(),
                (),
                |_| escape_html(&vs.blocked_reason),
                |_| escape_html(&vs.last_error),
            );
            format!(
                r#"<div class="group-box" style="margin-top:6px;background:{banner_bg};border:1px solid {banner_color};"><div class="mono-field-row" style="font-size:11.5px;color:{banner_color};"><strong>{title}</strong><div style="margin-top:2px;font-family:var(--mono);font-size:11px;word-break:break-word;">{detail}</div></div></div>"#
            )
        },
        |_| String::new(),
    ));

    let preview_html = mux::mux_opt_lazy(
        vs.last_screenshot_jpeg_base64.as_deref().filter(|s| !s.is_empty()),
        |b64| {
            let b64_esc = escape_html(b64);
            let pkg_hint = mux::mux2_lazy(
                !vs.last_package_name.is_empty(),
                (),
                |_| format!(r#"<div style="font-size:10.5px;color:var(--text-3);font-family:var(--mono);margin-bottom:4px;">{}</div>"#, escape_html(&vs.last_package_name)),
                |_| String::new(),
            );
            format!(
                r#"{pkg_hint}<img src="data:image/jpeg;base64,{b64_esc}" alt="后台虚拟屏预览" style="display:block;width:100%;max-height:220px;object-fit:contain;border-radius:6px;background:color-mix(in srgb, var(--overlay) 45%, transparent);" />"#
            )
        },
        || r#"<div style="font-size:11.5px;color:var(--text-3);text-align:center;padding:12px 0;">暂无虚拟屏实时预览，点击「观察」抓取画面</div>"#.to_string(),
    );
    let active_id_arg = vs
        .active_display_id
        .map_or_else(|| "local".to_string(), |id| id.to_string());
    let takeover_lbl = mux::mux2(vs.takeover_active, "恢复托管", "接管");
    let busy_lbl = mux::mux2(vs.in_flight, " · 执行中...", "");
    out.push_str(&format!(
        r#"<div class="group-box" style="margin-top:6px;"><div class="mono-field-row"><div style="font-size:11px;color:var(--text-3);margin-bottom:6px;">后台虚拟屏预览{busy_lbl}</div>{preview_html}<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;"><button type="button" class="mini-pill-action" data-android-cmd="startVScreen">开启副屏</button><button type="button" class="mini-pill-action" data-android-cmd="stopVScreen">停止副屏</button><button type="button" class="mini-pill-action" data-android-cmd="toggleVScreenPreview">副屏悬浮预览</button><button type="button" class="mini-pill-action" data-bop="vscreen:local:create">创建</button><button type="button" class="mini-pill-action" data-bop="vscreen:{active_id_arg}:observe">观察</button><button type="button" class="mini-pill-action" data-bop="vscreen:{active_id_arg}:destroy">销毁</button><button type="button" class="mini-pill-action" data-bop="vscreen:local:toggle_takeover">{takeover_lbl}</button></div></div></div>"#
    ));
    out
}

fn render_mobile_exec_image_preview(b64_opt: Option<&str>, alt: &str) -> String {
    mux::mux_opt_lazy(
        b64_opt.filter(|s| !s.trim().is_empty()),
        |b64| {
            let trimmed = b64.trim();
            let mime = mux::mux2(trimmed.starts_with("iVBOR"), "png", "jpeg");
            format!(
                r#"<img class="mobile-exec-preview" src="data:image/{mime};base64,{}" alt="{}" style="display:block;width:100%;max-height:240px;object-fit:contain;border-radius:8px;margin-top:8px;background:color-mix(in srgb, var(--overlay) 45%, transparent);" />"#,
                escape_html(trimmed),
                escape_html(alt),
            )
        },
        String::new,
    )
}

fn render_mobile_exec_screen_tab(store: &UiV2AppStore) -> String {
    let me = &store.mobile_exec;
    let mut out = render_vscreen_security_card(store);
    let a11y_lbl = mux::mux2(me.a11y_connected, "connected", "未连接");
    let a11y_dot = mux::mux2(me.a11y_connected, "status-dot is-ok", "status-dot is-muted");
    let shizuku_lbl = mux::mux2(me.a11y_shizuku_ready, "就绪", "未就绪");
    let fg_lbl = mux::mux2(
        me.a11y_foreground_pkg.trim().is_empty(),
        "—",
        me.a11y_foreground_pkg.as_str(),
    );
    let last_msg_html = mux::mux2_lazy(
        !me.a11y_last_action_msg.trim().is_empty(),
        (),
        |_| {
            format!(
                r#"<div style="margin-top:4px;font-size:11px;color:var(--text-2);word-break:break-word;">{}</div>"#,
                escape_html(&me.a11y_last_action_msg),
            )
        },
        |_| String::new(),
    );
    let preview_html =
        render_mobile_exec_image_preview(me.a11y_screenshot_b64.as_deref(), "无障碍截屏预览");
    let launch_val = escape_html(&me.launch_pkg_input);
    out.push_str(&render_sec_label("无障碍快捷操控", a11y_lbl));
    out.push_str(&format!(
        r#"<div class="group-box"><div class="mono-field-row"><div style="display:flex;flex-wrap:wrap;align-items:center;gap:8px;font-size:11.5px;"><span style="display:inline-flex;align-items:center;gap:5px;"><span class="{a11y_dot}"></span><strong>无障碍</strong> {a11y_lbl}</span><span style="color:var(--text-3);">Shizuku: {shizuku_lbl}</span><span style="color:var(--text-3);font-family:var(--mono);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">前台: {}</span></div>{last_msg_html}{preview_html}<div class="mobile-exec-controls" style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;"><button type="button" class="mini-pill-action" data-bop="a11y:local:status">刷新状态</button><button type="button" class="mini-pill-action" data-bop="a11y:local:screenshot">截屏预览</button><button type="button" class="mini-pill-action" data-bop="a11y:local:back">返回</button><button type="button" class="mini-pill-action" data-bop="a11y:local:home">主页</button><button type="button" class="mini-pill-action" data-bop="a11y:local:recents">最近任务</button></div><form data-bop-form="a11y-launch" style="display:flex;gap:6px;margin-top:10px;align-items:center;"><input type="text" id="input-a11y-launch-pkg" class="mono-input" style="margin-top:0;flex:1;min-width:0;font-family:var(--mono);" value="{launch_val}" placeholder="输入应用包名（如 com.android.settings）" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false" /><button type="submit" class="mini-pill-action" style="flex-shrink:0;background:var(--text);color:var(--bg);font-weight:600;">启动应用</button></form></div></div>"#,
        escape_html(fg_lbl),
    ));
    out
}

fn render_mobile_exec_browser_tab(store: &UiV2AppStore) -> String {
    let me = &store.mobile_exec;
    let bridge_btn = mux::mux2(
        is_storage_bridge_client(&store.bootstrap),
        r#"<button type="button" class="mini-pill-action" data-android-cmd="openBrowser">原生全屏打开</button>"#,
        "",
    );
    let last_msg_html = mux::mux2_lazy(
        !me.browser_last_msg.trim().is_empty(),
        (),
        |_| {
            format!(
                r#"<div style="margin-top:4px;font-size:11px;color:var(--text-2);word-break:break-word;">{}</div>"#,
                escape_html(&me.browser_last_msg),
            )
        },
        |_| String::new(),
    );
    let query_val = escape_html(&me.browser_query_input);
    let mut results_html = String::new();
    for hit in &me.browser_results {
        let title_esc = escape_html(mux::mux2(
            hit.title.trim().is_empty(),
            hit.url.as_str(),
            hit.title.as_str(),
        ));
        let url_esc = escape_html(&hit.url);
        let snip_html = mux::mux2_lazy(
            !hit.snippet.trim().is_empty(),
            (),
            |_| {
                format!(
                    r#"<div style="font-size:11px;color:var(--text-2);margin-top:3px;line-height:1.45;">{}</div>"#,
                    escape_html(&hit.snippet),
                )
            },
            |_| String::new(),
        );
        results_html.push_str(&format!(
            r#"<div class="group-box mobile-exec-browser-hit" style="margin-top:6px;"><div class="mono-field-row" style="display:flex;align-items:flex-start;justify-content:space-between;gap:8px;"><div style="min-width:0;flex:1;"><div style="font-size:12.5px;font-weight:600;color:var(--text);word-break:break-word;">{title_esc}</div><div style="font-size:10.5px;color:var(--text-3);font-family:var(--mono);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">{url_esc}</div>{snip_html}</div><button type="button" class="mini-pill-action" style="flex-shrink:0;" data-bop="android_browser:local:open" data-bop-arg1="{url_esc}">打开</button></div></div>"#
        ));
    }
    let preview_html =
        render_mobile_exec_image_preview(me.browser_screenshot_b64.as_deref(), "内置浏览器预览");
    let mut out = render_sec_label("内置浏览器", &format!("{} 标签", me.browser_tab_count));
    out.push_str(&format!(
        r#"<div class="group-box"><div class="mono-field-row"><div style="display:flex;align-items:center;justify-content:space-between;gap:8px;font-size:11.5px;"><span>当前打开标签：<strong>{}</strong></span><div style="display:inline-flex;gap:6px;flex-shrink:0;">{bridge_btn}<button type="button" class="text-link-mini" data-bop="android_browser:local:status">刷新</button></div></div>{last_msg_html}<form data-bop-form="android-browser-search" style="display:flex;flex-wrap:wrap;gap:6px;margin-top:10px;align-items:center;"><input type="text" id="input-android-browser-query" class="mono-input" style="margin-top:0;flex:1;min-width:160px;" value="{query_val}" placeholder="输入搜索关键词或网址 https://…" autocomplete="off" /><button type="submit" class="mini-pill-action" style="flex-shrink:0;background:var(--text);color:var(--bg);font-weight:600;">搜索</button><button type="button" class="mini-pill-action" style="flex-shrink:0;" data-bop-form="android-browser-open">打开网址</button></form>{preview_html}</div></div>{results_html}"#,
        me.browser_tab_count,
    ));
    out
}

/// First-class `手机执行` (Mobile Exec) L3 drawer combining Screen/VScreen/A11y, PRoot Shell, and Browser.
pub(crate) fn render_mobile_exec_drawer(store: &UiV2AppStore) -> String {
    let android_surface =
        is_storage_bridge_client(&store.bootstrap) || is_android_local_host_mode(&store.bootstrap);
    mux::mux2_lazy(
        android_surface,
        (),
        |_| {
            let active = store.mobile_exec.active_tab.as_str();
            let mut tabs_html = String::from(
                r#"<div class="mobile-exec-tabs" role="tablist" aria-label="手机执行标签页">"#,
            );
            for (key, label) in [
                ("screen", "屏幕与操控"),
                ("shell", "本机 Shell"),
                ("browser", "内置浏览器"),
            ] {
                let is_act = active == key || (key == "screen" && active != "shell" && active != "browser");
                let cls = mux::mux2(is_act, "tool-tab active is-active", "tool-tab");
                tabs_html.push_str(&format!(
                    r#"<button type="button" class="{cls}" role="tab" aria-selected="{is_act}" data-mobile-exec-tab="{key}">{label}</button>"#
                ));
            }
            tabs_html.push_str("</div>");

            let body = mux::priority_mux_lazy(
                store,
                [
                    (active == "shell", render_proot_sandbox_card),
                    (active == "browser", render_mobile_exec_browser_tab),
                ],
                render_mobile_exec_screen_tab,
            );
            format!(r#"<div class="mobile-exec-drawer">{tabs_html}{body}</div>"#)
        },
        |_| {
            r#"<div class="mobile-exec-drawer"><div class="group-box"><div class="mono-field-row" style="font-size:12px;color:var(--text-2);">手机执行（虚拟屏、本机 Shell 与内置浏览器）仅在本机 Android 客户端可用；桌面端请直接使用工作区终端。</div></div></div>"#.to_string()
        },
    )
}

fn render_mobile_capabilities_sub_tab(store: &UiV2AppStore) -> String {
    let mut out = render_sec_label("本机工具箱", "Android");
    out.push_str(
        r#"<div class="group-box ha-mobile-toolbox"><button type="button" class="group-item" data-android-cmd="openFileBrowser" data-android-tab="workspace"><div style="min-width:0;"><div style="font-weight:550;font-size:13px;">本地文件与挂载目录</div><div style="font-size:11.5px;color:var(--text-3);margin-top:2px;">浏览工作区、SAF 外部目录与存储占用清理</div></div><span style="font-size:12px;color:var(--text-2);flex-shrink:0;">打开 ›</span></button><button type="button" class="group-item" data-android-cmd="openBrowser"><div style="min-width:0;"><div style="font-weight:550;font-size:13px;">本机多标签浏览器</div><div style="font-size:11.5px;color:var(--text-3);margin-top:2px;">查看与接管 Agent 正在操作的网页搜索会话</div></div><span style="font-size:12px;color:var(--text-2);flex-shrink:0;">打开 ›</span></button><button type="button" class="group-item" data-android-cmd="openPermissionSetup"><div style="min-width:0;"><div style="font-weight:550;font-size:13px;">权限与无障碍设置向导</div><div style="font-size:11.5px;color:var(--text-3);margin-top:2px;">管理存储访问、无障碍服务、通知与电池策略</div></div><span style="font-size:12px;color:var(--text-2);flex-shrink:0;">配置 ›</span></button><div class="mono-field-row" style="display:flex;flex-wrap:wrap;gap:6px;border-top:1px solid var(--edge);"><button type="button" class="mini-pill-action" data-android-cmd="requestShizukuPermission">请求 Shizuku 授权</button><button type="button" class="mini-pill-action" data-android-cmd="repairAccessibilityWithShizuku">Shizuku 修复无障碍</button></div></div>"#,
    );
    out.push_str(&render_sec_label("本机内核控制", "Android"));
    out.push_str(
        r#"<div class="group-box"><div class="mono-field-row" style="display:flex;align-items:center;justify-content:space-between;gap:8px;"><span style="font-size:12px;color:var(--text-2);">本地运行内核</span><div style="display:inline-flex;gap:6px;flex-shrink:0;"><button type="button" class="mini-pill-action" data-bop="android:local:get_kernel_status">内核状态</button><button type="button" class="mini-pill-action" data-bop="android:local:restart_daemon">重启内核</button></div></div></div>"#,
    );
    out.push_str(&render_vscreen_security_card(store));
    out.push_str(&render_proot_sandbox_card(store));
    out
}

// @table:decisions object=UiV2SettingsPage kind=settings_page_title module=dual_layer_settings_chip
pub const SETTINGS_PAGE_TABLE: &[(&'static str, &'static str)] = &[
    ("nodes", "本机与远端节点"),
    ("zterm", "ZTerm 跨机账号"),
    ("providers", "Provider 连接池"),
    ("routing", "角色路由与回退"),
    ("mcp", "MCP 插件池"),
    ("channels", "QQ Bot 与通道"),
    ("sandbox", "本地 Linux 环境（PRoot）"),
    ("storage", "外部目录挂载与白名单"),
    ("vscreen", "手机控制与后台虚拟屏"),
    ("mobile", "手机控制与后台虚拟屏"),
    ("safety", "安全守卫与密码保险箱"),
    ("background", "后台运行与内置工具"),
    ("ota", "无感 OTA 与回滚"),
    ("plugins", "动态插件与自进化"),
    ("appearance", "外观与调试"),
];

fn lookup_settings_page_title(tab: &str) -> &'static str {
    appsdk_table_engine::find_rule(SETTINGS_PAGE_TABLE, |r| r.0 == tab)
        .ok()
        .flatten()
        .map(|r| r.1)
        .unwrap_or("Provider 连接池")
}

fn render_settings_nav_row(
    icon: IconId,
    dot: DotSemantic,
    title: &str,
    subtitle: &str,
    meta: &str,
    attr_name: &str,
    attr_val: &str,
    extra_attr: &str,
) -> String {
    let icon_svg = render_icon_svg(icon, 16, dot);
    let title_esc = escape_html(title);
    let sub_esc = escape_html(subtitle);
    let meta_esc = escape_html(meta);
    let extra = mux::mux2_owned(
        extra_attr.is_empty(),
        String::new(),
        format!(" {extra_attr}"),
    );
    format!(
        r#"<button type="button" class="v2-settings-row" {attr_name}="{attr_val}"{extra}><span class="v2-settings-row-icon" aria-hidden="true">{icon_svg}</span><span class="v2-settings-row-body"><span class="v2-settings-row-title">{title_esc}</span><span class="v2-settings-row-sub">{sub_esc}</span></span><span class="v2-settings-row-meta">{meta_esc}</span><span class="v2-settings-chevron" aria-hidden="true">›</span></button>"#
    )
}

fn render_settings_section(title: &str, rows_html: &str) -> String {
    let title_esc = escape_html(title);
    format!(
        r#"<section class="v2-settings-section"><div class="v2-settings-section-title">{title_esc}</div><div class="v2-settings-list">{rows_html}</div></section>"#
    )
}

fn render_settings_home(store: &UiV2AppStore) -> String {
    let is_remote_only = is_remote_ui_only_client(&store.bootstrap);
    let is_harmony = store.bootstrap.platform == ClientPlatform::Harmony;
    let is_android_ota = supports_client_app_ota(&store.bootstrap);
    let is_bridge = is_storage_bridge_client(&store.bootstrap);
    let is_local_android = is_connected_to_local_android(store);

    let host_label = store
        .hosts
        .iter()
        .find(|h| h.host_id == store.conn.connected_host_id)
        .map(|h| h.display_name.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("未连接");
    let host_dot = store.conn.status_dot();
    let zt_meta = mux::mux2_owned(
        store.zterm_state.logged_in,
        format!("已登录 ({}台)", store.zterm_state.machines.len()),
        "未登录".to_string(),
    );
    let zt_dot = mux::mux2(
        store.zterm_state.logged_in,
        DotSemantic::Normal,
        DotSemantic::None,
    );

    let enabled_provs = store.provider_pool.iter().filter(|p| p.enabled).count();
    let prov_meta = format!("{enabled_provs} 个启用");
    let default_route_meta = mux::mux2_owned(
        store.default_provider_id.is_empty(),
        "未配置".to_string(),
        format_prov_model(&store.default_provider_id, &store.default_model_id),
    );
    let mcp_meta = format!("{} 个服务", store.mcp_servers.len());
    let qq_meta = mux::mux2(
        store.remote_flags.qq_gateway_on,
        "已开启",
        "未开启",
    );
    let vault_meta = format!("{} 台凭证", store.vault_entries.len());
    let ota_meta = mux::mux2_owned(
        store.remote_flags.ota_staged_version.is_some(),
        "有新版本".to_string(),
        store.remote_flags.active_daemon_version.clone(),
    );
    let ota_row = render_settings_nav_row(
        IconId::SysOta,
        mux::mux2(
            store.remote_flags.ota_staged_version.is_some(),
            DotSemantic::Normal,
            DotSemantic::None,
        ),
        "无感 OTA 与回滚",
        mux::mux2(
            is_android_ota,
            "检查 App 客户端升级、守护进程版本与待切换更新包",
            "查看守护进程版本、待切换更新包与双备份灾备",
        ),
        &ota_meta,
        "data-server-tab",
        "ota",
        "",
    );
    let pending_plugins = store
        .dynamic_plugins
        .iter()
        .filter(|p| p.status == "ready_to_promote")
        .count()
        + store.pending_upgrade_request_count();
    let plugins_meta = mux::mux2_owned(
        pending_plugins > 0,
        format!("{pending_plugins} 待批"),
        format!("{} 个插件", store.dynamic_plugins.len()),
    );
    let plugins_row = render_settings_nav_row(
        IconId::PanelInbox,
        mux::mux2(
            pending_plugins > 0,
            DotSemantic::Abnormal,
            mux::mux2(
                store.rsi_auto_evolve_enabled,
                DotSemantic::Normal,
                DotSemantic::None,
            ),
        ),
        "动态插件与自进化",
        "查看 Sidecar/Wasm 插件健康、彩排回执与人工热切审批",
        &plugins_meta,
        "data-server-tab",
        "plugins",
        "",
    );

    mux::mux2_lazy(
        is_remote_only,
        (),
        |_| {
            let mut primary_rows = String::new();
            primary_rows.push_str(&render_settings_nav_row(
                IconId::SpaceMenu,
                host_dot,
                "远端节点连接",
                "切换 Tailscale / LAN / 中继节点与访问令牌",
                host_label,
                "data-server-tab",
                "nodes",
                "",
            ));
            primary_rows.push_str(&render_settings_nav_row(
                IconId::PanelOverview,
                mux::mux2(enabled_provs > 0, DotSemantic::Normal, DotSemantic::Abnormal),
                "Provider 连接池",
                "增删远端服务商、API Key 与模型发现",
                &prov_meta,
                "data-server-tab",
                "providers",
                "",
            ));
            primary_rows.push_str(&render_settings_nav_row(
                IconId::SysGear,
                DotSemantic::None,
                "角色路由与回退",
                "配置交互 Agent / 编排 / Worker / 审查模型",
                &default_route_meta,
                "data-server-tab",
                "routing",
                "",
            ));

            let pref_rows = render_settings_nav_row(
                IconId::ActTheme,
                DotSemantic::None,
                "外观与调试",
                "切换深浅主题、调试模式与连接信息",
                "主题 / 调试",
                "data-server-tab",
                "appearance",
                "",
            );

            let mut adv_rows = String::new();
            adv_rows.push_str(&render_settings_nav_row(
                IconId::AgentExplicit,
                zt_dot,
                "ZTerm 跨机账号",
                "管理中继账号、远端设备列表与快速执行",
                &zt_meta,
                "data-server-tab",
                "zterm",
                "",
            ));
            adv_rows.push_str(&render_settings_nav_row(
                IconId::PanelInbox,
                DotSemantic::None,
                "MCP 插件池",
                "管理 MCP 工具服务器、探测状态与外部导入",
                &mcp_meta,
                "data-server-tab",
                "mcp",
                "",
            ));
            adv_rows.push_str(&render_settings_nav_row(
                IconId::AgentExplicit,
                mux::mux2(
                    store.remote_flags.qq_gateway_on,
                    DotSemantic::Normal,
                    DotSemantic::None,
                ),
                "QQ Bot 与通道",
                "配置私有隔离凭据、配对码与跨端消息通道",
                qq_meta,
                "data-server-tab",
                "channels",
                "",
            ));
            adv_rows.push_str(&render_settings_nav_row(
                IconId::ToolGuard,
                mux::mux2(
                    store.remote_flags.sandbox_fence_on,
                    DotSemantic::Normal,
                    DotSemantic::Abnormal,
                ),
                "安全守卫与密码保险箱",
                "破坏性命令拦截守卫与私有隔离凭证保险箱",
                &vault_meta,
                "data-server-tab",
                "safety",
                "",
            ));
            adv_rows.extend((!is_harmony).then(|| ota_row.as_str()));
            adv_rows.push_str(&plugins_row);

            let mut out = String::with_capacity(3200);
            out.push_str(r#"<div class="v2-settings-home">"#);
            out.extend(store.auth_issue.map(|issue_kind| {
                let meta = lookup_remote_auth_issue_meta(issue_kind);
                format!(
                    r#"<button type="button" class="context-notice-pill" data-server-tab="nodes" style="width:100%;text-align:left;cursor:pointer;flex-direction:column;align-items:flex-start;gap:4px;margin-bottom:8px;"><div>{}</div><div style="font-size:11.5px;color:var(--text-2);">{}</div></button>"#,
                    render_dot_label(meta.dot, meta.title, true),
                    escape_html(meta.guidance)
                )
            }));
            out.push_str(&render_settings_section("远端连接与模型", &primary_rows));
            out.push_str(&render_settings_section("外观与偏好", &pref_rows));
            out.push_str(&format!(
                r#"<details class="v2-settings-section" style="margin-top:4px;"><summary class="v2-settings-section-title" style="cursor:pointer;list-style:none;display:flex;justify-content:space-between;align-items:center;"><span>远端服务器管理（高级）</span><span style="font-size:11px;opacity:0.7;">展开 ▾</span></summary><div class="v2-settings-list">{adv_rows}</div></details>"#
            ));
            out.push_str("</div>");
            out
        },
        |_| {
            let mut conn_rows = String::new();
            conn_rows.push_str(&render_settings_nav_row(
                IconId::SpaceMenu,
                host_dot,
                "本机与远端节点",
                "切换 Tailscale / LAN / 本机内核连接与访问令牌",
                host_label,
                "data-server-tab",
                "nodes",
                "",
            ));
            conn_rows.push_str(&render_settings_nav_row(
                IconId::AgentExplicit,
                zt_dot,
                "ZTerm 跨机账号",
                "管理中继账号、远端设备列表与快速执行",
                &zt_meta,
                "data-server-tab",
                "zterm",
                "",
            ));

            let mut model_rows = String::new();
            model_rows.push_str(&render_settings_nav_row(
                IconId::PanelOverview,
                mux::mux2(enabled_provs > 0, DotSemantic::Normal, DotSemantic::Abnormal),
                "Provider 连接池",
                "增删服务商、API Key、协议类型与模型发现",
                &prov_meta,
                "data-server-tab",
                "providers",
                "",
            ));
            model_rows.push_str(&render_settings_nav_row(
                IconId::SysGear,
                DotSemantic::None,
                "角色路由与回退",
                "配置交互 Agent / 编排 / Worker / 审查模型与回退",
                &default_route_meta,
                "data-server-tab",
                "routing",
                "",
            ));

            let mut runtime_rows = String::new();
            runtime_rows.push_str(&render_settings_nav_row(
                IconId::PanelInbox,
                DotSemantic::None,
                "MCP 插件池",
                "管理 MCP 工具服务器、探测状态与外部导入",
                &mcp_meta,
                "data-server-tab",
                "mcp",
                "",
            ));
            runtime_rows.push_str(&render_settings_nav_row(
                IconId::AgentExplicit,
                mux::mux2(
                    store.remote_flags.qq_gateway_on,
                    DotSemantic::Normal,
                    DotSemantic::None,
                ),
                "QQ Bot 与通道",
                "配置私有隔离凭据、配对码与跨端消息通道",
                qq_meta,
                "data-server-tab",
                "channels",
                "",
            ));
            runtime_rows.extend(is_local_android.then(|| {
                let sb_badge =
                    sandbox_status_badge(store.sandbox_state.installed, store.sandbox_state.enabled);
                render_settings_nav_row(
                    IconId::SysGear,
                    mux::mux2(
                        store.sandbox_state.installed && store.sandbox_state.enabled,
                        DotSemantic::Normal,
                        DotSemantic::None,
                    ),
                    "本地 Linux 环境（PRoot Alpine）",
                    "镜像源切换、沙箱启停、重置与命令测试",
                    sb_badge.label,
                    "data-server-tab",
                    "sandbox",
                    "",
                )
            }));

            let storage_section = mux::mux2_lazy(
                is_bridge,
                (),
                |_| {
                    let mut s_rows = String::new();
                    s_rows.push_str(&render_settings_nav_row(
                        IconId::PanelOverview,
                        DotSemantic::None,
                        "本地文件与存储空间",
                        "浏览工作区、分享文件与空间占用清理",
                        "打开",
                        "data-android-cmd",
                        "openFileBrowser",
                        r#"data-android-tab="workspace""#,
                    ));
                    let wl_meta = format!(
                        "{} 项可写",
                        store.android_storage_policy.writable_allowlist.len()
                    );
                    s_rows.push_str(&render_settings_nav_row(
                        IconId::ToolGuard,
                        mux::mux2(
                            store.android_storage_policy.permission_granted,
                            DotSemantic::Normal,
                            DotSemantic::Abnormal,
                        ),
                        "外部目录挂载（SAF）与白名单",
                        "默认只读保护、添加可写目录与系统选择器挂载",
                        &wl_meta,
                        "data-server-tab",
                        "storage",
                        "",
                    ));
                    render_settings_section("存储与文件", &s_rows)
                },
                |_| String::new(),
            );

            let mut perm_rows = String::new();
            perm_rows.extend(is_bridge.then(|| {
                let mut block = String::new();
                block.push_str(&render_settings_nav_row(
                    IconId::ToolGuard,
                    DotSemantic::Normal,
                    "系统权限（一键申请）",
                    "通知、所有文件访问、悬浮窗、安装、电池与无障碍",
                    "向导",
                    "data-android-cmd",
                    "openPermissionSetup",
                    "",
                ));
                block.push_str(&render_settings_nav_row(
                    IconId::SysGear,
                    DotSemantic::Normal,
                    "Shizuku 提权与无障碍",
                    "免 Root 一键授予全部权限、修复无障碍与虚拟屏",
                    "无需 Root",
                    "data-android-cmd",
                    "openShizukuSetup",
                    "",
                ));
                block
            }));
            perm_rows.extend(is_local_android.then(|| {
                let vs_badge = vscreen_channel_badge(&store.vscreen_state.channel);
                render_settings_nav_row(
                    IconId::ToolGuard,
                    mux::mux2(
                        store.vscreen_state.channel == "shizuku_adb"
                            || store.vscreen_state.channel == "root",
                        DotSemantic::Normal,
                        DotSemantic::None,
                    ),
                    "手机控制与后台虚拟屏",
                    "切换主力机/备用机策略、预览与操控后台副屏",
                    vs_badge.label,
                    "data-server-tab",
                    "vscreen",
                    "",
                )
            }));
            perm_rows.push_str(&render_settings_nav_row(
                IconId::ToolGuard,
                mux::mux2(
                    store.remote_flags.sandbox_fence_on,
                    DotSemantic::Normal,
                    DotSemantic::Abnormal,
                ),
                "安全守卫与密码保险箱",
                "破坏性命令拦截守卫与私有隔离凭证保险箱",
                &vault_meta,
                "data-server-tab",
                "safety",
                "",
            ));

            let mut sys_rows = String::new();
            sys_rows.extend(is_local_android.then(|| {
                render_settings_nav_row(
                    IconId::SysGear,
                    DotSemantic::Normal,
                    "后台运行与内置工具",
                    "本地内核控制、内置浏览器与快捷入口",
                    "本机内核",
                    "data-server-tab",
                    "background",
                    "",
                )
            }));
            sys_rows.push_str(&ota_row);
            sys_rows.push_str(&render_settings_nav_row(
                IconId::ActTheme,
                DotSemantic::None,
                "外观与调试",
                "切换深浅主题、调试模式与客户端信息",
                "主题 / 调试",
                "data-server-tab",
                "appearance",
                "",
            ));

            let mut out = String::with_capacity(4800);
            out.push_str(r#"<div class="v2-settings-home">"#);
            out.push_str(&render_settings_section("连接与节点", &conn_rows));
            out.push_str(&render_settings_section("模型与 Provider", &model_rows));
            out.push_str(&render_settings_section("Agent 运行时", &runtime_rows));
            out.push_str(&storage_section);
            out.push_str(&render_settings_section("权限与设备控制", &perm_rows));
            out.push_str(&render_settings_section("后台、更新与外观", &sys_rows));
            out.push_str("</div>");
            out
        },
    )
}

fn render_background_tools_sub_tab() -> String {
    let mut out = render_sec_label("本机内核控制", "Android");
    out.push_str(
        r#"<div class="group-box"><div class="mono-field-row" style="display:flex;align-items:center;justify-content:space-between;gap:8px;"><span style="font-size:12px;color:var(--text-2);">本地运行内核</span><div style="display:inline-flex;gap:6px;flex-shrink:0;"><button type="button" class="mini-pill-action" data-bop="android:local:get_kernel_status">内核状态</button><button type="button" class="mini-pill-action" data-bop="android:local:restart_daemon">重启内核</button></div></div></div>"#,
    );
    out.push_str(&render_sec_label("悬浮窗口与副屏", "Android"));
    out.push_str(
        r#"<div class="group-box ha-mobile-toolbox"><button type="button" class="group-item" data-android-cmd="toggleGlobalFloatingWindow"><div style="min-width:0;"><div style="font-weight:550;font-size:13px;">CEO 全局悬浮球</div><div style="font-size:11.5px;color:var(--text-3);margin-top:2px;">在其他应用上方快速唤起 CEO 总控与查看审批</div></div><span style="font-size:12px;color:var(--text-2);flex-shrink:0;">切换 ›</span></button><button type="button" class="group-item" data-android-cmd="toggleVScreenPreview"><div style="min-width:0;"><div style="font-weight:550;font-size:13px;">副屏悬浮预览</div><div style="font-size:11.5px;color:var(--text-3);margin-top:2px;">在桌面悬浮小窗中实时查看后台虚拟屏画面</div></div><span style="font-size:12px;color:var(--text-2);flex-shrink:0;">切换 ›</span></button></div>"#,
    );
    out.push_str(&render_sec_label("快捷工具", "Android"));
    out.push_str(
        r#"<div class="group-box ha-mobile-toolbox"><button type="button" class="group-item" data-android-cmd="openBrowser"><div style="min-width:0;"><div style="font-weight:550;font-size:13px;">本机多标签浏览器</div><div style="font-size:11.5px;color:var(--text-3);margin-top:2px;">查看与接管 Agent 正在操作的网页搜索会话</div></div><span style="font-size:12px;color:var(--text-2);flex-shrink:0;">打开 ›</span></button><button type="button" class="group-item" data-android-cmd="openFileBrowser" data-android-tab="workspace"><div style="min-width:0;"><div style="font-weight:550;font-size:13px;">本地文件与挂载目录</div><div style="font-size:11.5px;color:var(--text-3);margin-top:2px;">浏览工作区、SAF 外部目录与存储占用清理</div></div><span style="font-size:12px;color:var(--text-2);flex-shrink:0;">打开 ›</span></button><button type="button" class="group-item" data-android-cmd="openShizukuSetup"><div style="min-width:0;"><div style="font-weight:550;font-size:13px;">Shizuku 提权与无障碍</div><div style="font-size:11.5px;color:var(--text-3);margin-top:2px;">免 Root 一键授权、修复无障碍与虚拟副屏</div></div><span style="font-size:12px;color:var(--text-2);flex-shrink:0;">打开 ›</span></button><button type="button" class="group-item" data-android-cmd="openPermissionSetup"><div style="min-width:0;"><div style="font-weight:550;font-size:13px;">系统权限向导</div><div style="font-size:11.5px;color:var(--text-3);margin-top:2px;">逐项检查与一键申请 6 项系统权限</div></div><span style="font-size:12px;color:var(--text-2);flex-shrink:0;">配置 ›</span></button></div>"#,
    );
    out
}

fn render_appearance_sub_tab(store: &UiV2AppStore) -> String {
    let ver = escape_html(&store.remote_flags.active_daemon_version);
    let host_esc = escape_html(&store.conn.connected_host_id);
    let mut out = render_sec_label("外观与显示", "Theme");
    out.push_str(
        r#"<div class="group-box"><button type="button" class="group-item" data-ui-act="toggle-theme" style="width:100%;display:flex;align-items:center;justify-content:space-between;gap:10px;"><span>切换深色 / 浅色主题</span><span style="font-size:12px;color:var(--text-2);">切换</span></button><button type="button" class="group-item" id="ha-debug-toggle" data-ui-act="toggle-debug" aria-pressed="false" style="width:100%;display:flex;align-items:center;justify-content:space-between;gap:10px;"><span>调试模式</span><span class="debug-only">ON</span></button></div>"#,
    );
    out.push_str(&render_sec_label("版本与节点", "Info"));
    out.push_str(&format!(
        r#"<div class="group-box"><div class="mono-field-row" style="font-size:12px;color:var(--text-2);display:flex;flex-direction:column;gap:4px;"><div>当前节点：<span style="font-family:var(--mono);color:var(--text);">{host_esc}</span></div><div>内核版本：<span style="font-family:var(--mono);color:var(--text);">{ver}</span></div></div></div>"#
    ));
    out
}

fn render_provider_model_probe_cell(
    probe: Option<&crate::provider_editor::ProviderModelProbeState>,
) -> String {
    mux::mux_opt_lazy(
        probe,
        |st| {
            let is_probing =
                st.status == crate::provider_editor::ProviderModelProbeStatus::Probing;
            let is_ok = st.status == crate::provider_editor::ProviderModelProbeStatus::Ok;
            let badge_cls = mux::mux2(
                is_probing,
                "v2-pw-probe-badge is-probing",
                mux::mux2(
                    is_ok,
                    "v2-pw-probe-badge is-ok",
                    "v2-pw-probe-badge is-err",
                ),
            );
            let badge_txt = mux::mux2_owned(
                is_probing,
                "探活中…".to_string(),
                mux::mux2_owned(
                    is_ok,
                    mux::mux_opt_lazy(
                        st.latency_ms,
                        |ms| format!("可用 · {ms}ms"),
                        || "可用".to_string(),
                    ),
                    mux::mux_opt_lazy(
                        st.latency_ms,
                        |ms| format!("失败 · {ms}ms"),
                        || "失败".to_string(),
                    ),
                ),
            );
            let detail_txt = mux::mux2_lazy(
                is_ok && !st.reply_preview.is_empty(),
                (),
                |_| {
                    format!(
                        r#"<span class="v2-pw-probe-detail">{}</span>"#,
                        escape_html(&st.reply_preview)
                    )
                },
                |_| {
                    mux::mux2_lazy(
                        !is_ok && !is_probing && !st.error.is_empty(),
                        (),
                        |_| {
                            format!(
                                r#"<span class="v2-pw-probe-detail is-err">{}</span>"#,
                                escape_html(&st.error)
                            )
                        },
                        |_| String::new(),
                    )
                },
            );
            format!(r#"<span class="{badge_cls}">{badge_txt}</span>{detail_txt}"#)
        },
        || r#"<span class="v2-pw-probe-badge is-idle">未探活</span>"#.to_string(),
    )
}

fn render_provider_workbench_list(store: &UiV2AppStore) -> String {
    let draft = &store.provider_editor;
    let mut rows = String::new();
    rows.push_str(&mux::mux2_lazy(
        draft.is_new,
        (),
        |_| {
            let new_lbl = mux::mux2_owned(
                !draft.label.trim().is_empty(),
                draft.label.trim().to_string(),
                "新建 Provider".to_string(),
            );
            let new_id = mux::mux2_owned(
                !draft.id.trim().is_empty(),
                draft.id.trim().to_string(),
                "未命名 ID".to_string(),
            );
            format!(
                r#"<button type="button" class="v2-pw-item is-active" data-bop="provider_ui::new_provider"><div class="v2-pw-item-top"><span class="dot prob" aria-hidden="true"></span><span class="v2-pw-item-name">{}</span><span class="v2-pw-pill">新建</span></div><div class="v2-pw-item-meta">{}</div></button>"#,
                escape_html(&new_lbl),
                escape_html(&new_id),
            )
        },
        |_| String::new(),
    ));
    for p in &store.provider_pool {
        let is_selected = !draft.is_new && draft.editing_id == p.id;
        let is_default = p.id == store.default_provider_id;
        let item_cls = mux::mux2(is_selected, "v2-pw-item is-active", "v2-pw-item");
        let dot_cls = mux::mux2(!p.enabled, "off", mux::mux2(p.healthy, "ok", "prob"));
        let pid_esc = escape_html(&p.id);
        let def_pill = mux::mux2(is_default, r#"<span class="v2-pw-pill">默认</span>"#, "");
        let off_pill = mux::mux2(!p.enabled, r#"<span class="v2-pw-pill is-muted">停用</span>"#, "");
        let type_lbl = mux::mux2_owned(
            p.kind == "http" && !p.protocol.is_empty(),
            format!("HTTP · {}", p.protocol),
            p.kind.clone(),
        );
        let url_html = mux::mux2_lazy(
            !p.base_url.trim().is_empty(),
            (),
            |_| {
                format!(
                    r#"<div class="v2-pw-item-url">{}</div>"#,
                    escape_html(p.base_url.trim())
                )
            },
            |_| String::new(),
        );
        rows.push_str(&format!(
            r#"<button type="button" class="{item_cls}" data-bop="provider_ui:{pid_esc}:select_provider"><div class="v2-pw-item-top"><span class="dot {dot_cls}" aria-hidden="true"></span><span class="v2-pw-item-name">{}</span>{def_pill}{off_pill}</div><div class="v2-pw-item-meta"><span class="v2-pw-mono">{pid_esc}</span><span>·</span><span>{}</span><span>·</span><span>{} 模型</span></div>{url_html}</button>"#,
            escape_html(&p.label),
            escape_html(&type_lbl),
            p.models.len(),
        ));
    }
    rows.push_str(&mux::mux2_lazy(
        store.provider_pool.is_empty() && !draft.is_new,
        (),
        |_| r#"<div class="v2-pw-empty">连接池为空，点击「+ 添加 Provider」创建第一个服务商。</div>"#.to_string(),
        |_| String::new(),
    ));
    format!(
        r#"<aside class="v2-pw-list" aria-label="Provider 列表"><div class="v2-pw-list-head"><span>已配置服务商</span><span class="v2-pw-muted">{}</span></div><div class="v2-pw-list-body">{rows}</div></aside>"#,
        store.provider_pool.len(),
    )
}

fn render_provider_workbench_editor(store: &UiV2AppStore) -> String {
    let draft = &store.provider_editor;
    let probe_key = crate::provider_editor::provider_probe_key(draft);
    let sel = |cur: &str, v: &str| mux::mux2(cur == v, " selected", "");
    let title_txt = mux::mux2_owned(
        draft.is_new,
        mux::mux2_owned(
            !draft.label.trim().is_empty(),
            draft.label.trim().to_string(),
            "新建 Provider".to_string(),
        ),
        mux::mux2_owned(
            !draft.label.trim().is_empty(),
            draft.label.trim().to_string(),
            draft.editing_id.clone(),
        ),
    );
    let is_default = !draft.is_new && draft.editing_id == store.default_provider_id;
    let def_pill = mux::mux2(is_default, r#"<span class="v2-pw-pill">默认 Provider</span>"#, "");
    let dirty_pill = mux::mux2(
        draft.dirty,
        r#"<span class="v2-pw-pill is-warn">未保存更改</span>"#,
        "",
    );
    let saving_pill = mux::mux2(
        draft.saving,
        r#"<span class="v2-pw-pill is-info">保存中…</span>"#,
        "",
    );
    let set_def_btn = mux::mux2_lazy(
        !draft.is_new && draft.enabled && !is_default,
        (),
        |_| {
            let pid_esc = escape_html(&draft.editing_id);
            format!(
                r#"<button type="button" class="v2-pw-btn" data-bop="provider:{pid_esc}:set_defaults">设为默认</button>"#
            )
        },
        |_| String::new(),
    );
    let toggle_lbl = mux::mux2(draft.enabled, "停用", "启用");
    let reset_btn = mux::mux2(
        draft.dirty,
        r#"<button type="button" class="v2-pw-btn" data-bop="provider_ui::reset_draft">重置</button>"#,
        "",
    );
    let delete_btn = mux::mux2_lazy(
        !draft.is_new && !draft.editing_id.trim().is_empty(),
        (),
        |_| {
            let pid_esc = escape_html(&draft.editing_id);
            format!(
                r#"<button type="button" class="v2-pw-btn is-danger" data-bop="provider:{pid_esc}:delete" data-bop-confirm="确认移除 Provider `{pid_esc}`？">删除</button>"#
            )
        },
        |_| String::new(),
    );
    let save_lbl = mux::mux2(draft.saving, "保存中…", "保存配置");
    let save_disabled = mux::mux2(draft.saving, " disabled", "");
    let id_readonly = mux::mux2(!draft.is_new, " readonly", "");
    let key_input_type = mux::mux2(draft.show_api_key, "text", "password");
    let key_toggle_lbl = mux::mux2(draft.show_api_key, "隐藏", "显示");
    let key_badge = mux::mux2(
        draft.has_api_key && !draft.is_new,
        r#"<span class="v2-pw-hint">已配置密钥，留空保持不变</span>"#,
        r#"<span class="v2-pw-hint">仅保存时发送，无鉴权可留空</span>"#,
    );
    let key_placeholder = mux::mux2(
        draft.has_api_key && !draft.is_new,
        "留空保持原 API Key 不变",
        "sk-...",
    );
    let proto_norm = crate::provider_editor::normalize_editor_protocol(&draft.protocol);
    let oauth_block = mux::mux2_lazy(
        draft.kind == "codex-oauth" && !draft.is_new && !draft.editing_id.trim().is_empty(),
        (),
        |_| {
            let pid_esc = escape_html(&draft.editing_id);
            let auth_txt = mux::mux2_owned(
                draft.oauth_authorized,
                mux::mux2_owned(
                    !draft.oauth_email.is_empty(),
                    format!("已授权（{}）", escape_html(&draft.oauth_email)),
                    "已完成 OAuth 授权".to_string(),
                ),
                "尚未完成 OAuth 授权".to_string(),
            );
            let disc_btn = mux::mux2_lazy(
                draft.oauth_authorized,
                (),
                |_| {
                    format!(
                        r#"<button type="button" class="v2-pw-btn is-danger" data-bop="provider:{pid_esc}:oauth_disconnect">断开授权</button>"#
                    )
                },
                |_| String::new(),
            );
            format!(
                r#"<div class="v2-pw-oauth-bar"><div><strong>Codex OAuth 状态：</strong><span>{auth_txt}</span></div><div class="v2-pw-btn-row"><button type="button" class="v2-pw-btn" data-bop="provider:{pid_esc}:oauth_import_local">导入本机凭证</button><button type="button" class="v2-pw-btn" data-bop="provider:{pid_esc}:oauth_start">浏览器 OAuth 登录</button>{disc_btn}</div></div>"#
            )
        },
        |_| String::new(),
    );

    let adv_lbl = mux::mux2(draft.show_advanced, "▾ 收起高级运行参数", "▸ 高级运行参数");
    let adv_html = mux::mux2_lazy(
        draft.show_advanced,
        (),
        |_| {
            format!(
                r#"<div class="v2-pw-adv-body"><div class="v2-pw-adv-grid"><div class="v2-pw-field"><label class="v2-pw-label" for="input-prov-maxtok">maxTokens</label><input type="number" id="input-prov-maxtok" class="v2-pw-input v2-pw-mono" data-prov-draft-field="max_tokens" data-sync-value="1" value="{}" min="1024" max="262144" /></div><div class="v2-pw-field"><label class="v2-pw-label" for="input-prov-first-timeout">首包超时 (ms)</label><input type="number" id="input-prov-first-timeout" class="v2-pw-input v2-pw-mono" data-prov-draft-field="first_response_timeout_ms" data-sync-value="1" value="{}" min="1000" step="1000" /></div><div class="v2-pw-field"><label class="v2-pw-label" for="input-prov-timeout">总超时 (ms)</label><input type="number" id="input-prov-timeout" class="v2-pw-input v2-pw-mono" data-prov-draft-field="timeout_ms" data-sync-value="1" value="{}" placeholder="默认不限" min="1000" step="1000" /></div><div class="v2-pw-field"><label class="v2-pw-label" for="input-prov-inflight">最大并发 (maxInFlight)</label><input type="number" id="input-prov-inflight" class="v2-pw-input v2-pw-mono" data-prov-draft-field="max_in_flight" data-sync-value="1" value="{}" placeholder="默认自动" min="0" /></div><div class="v2-pw-field"><label class="v2-pw-label" for="input-prov-cache-key">Prompt Cache Key</label><select id="input-prov-cache-key" class="v2-pw-input" data-prov-draft-field="send_prompt_cache_key" data-sync-value="1"><option value=""{}>默认</option><option value="true"{}>启用</option><option value="false"{}>禁用</option></select></div><div class="v2-pw-field"><label class="v2-pw-label" for="input-prov-cache-retention">Cache Retention</label><input type="text" id="input-prov-cache-retention" class="v2-pw-input v2-pw-mono" data-prov-draft-field="prompt_cache_retention" data-sync-value="1" value="{}" placeholder="例如 24h / in_memory" autocomplete="off" /></div><div class="v2-pw-field"><label class="v2-pw-label" for="input-prov-anthropic-ttl">Anthropic Cache TTL</label><input type="text" id="input-prov-anthropic-ttl" class="v2-pw-input v2-pw-mono" data-prov-draft-field="anthropic_cache_ttl" data-sync-value="1" value="{}" placeholder="例如 5m / 1h" autocomplete="off" /></div></div><div class="v2-pw-field" style="margin-top:8px;"><label class="v2-pw-label" for="input-prov-headers">自定义 Headers (JSON 对象)</label><textarea id="input-prov-headers" class="v2-pw-textarea v2-pw-mono" rows="3" data-prov-draft-field="headers_json" data-sync-value="1" placeholder='{{"X-Custom-Header": "value"}}'>{}</textarea></div></div>"#,
                draft.max_tokens,
                draft.first_response_timeout_ms,
                escape_html(&draft.timeout_ms),
                escape_html(&draft.max_in_flight),
                sel(&draft.send_prompt_cache_key, ""),
                sel(&draft.send_prompt_cache_key, "true"),
                sel(&draft.send_prompt_cache_key, "false"),
                escape_html(&draft.prompt_cache_retention),
                escape_html(&draft.anthropic_cache_ttl),
                escape_html(&draft.headers_json),
            )
        },
        |_| String::new(),
    );

    let filter_lc = draft.model_filter.trim().to_ascii_lowercase();
    let visible_models: Vec<&String> = draft
        .models
        .iter()
        .filter(|m| filter_lc.is_empty() || m.to_ascii_lowercase().contains(&filter_lc))
        .collect();
    let model_count_lbl = mux::mux2_owned(
        filter_lc.is_empty(),
        format!("共 {} 个", draft.models.len()),
        format!("显示 {} / {}", visible_models.len(), draft.models.len()),
    );
    let default_model_pill = mux::mux2_lazy(
        !draft.default_model.trim().is_empty(),
        (),
        |_| {
            format!(
                r#"<span class="v2-pw-pill">默认：<span class="v2-pw-mono">{}</span></span>"#,
                escape_html(&draft.default_model)
            )
        },
        |_| String::new(),
    );
    let discover_lbl = mux::mux2(draft.discovering, "拉取中…", "自动拉取模型");
    let discover_disabled = mux::mux2(draft.discovering, " disabled", "");
    let clear_models_btn = mux::mux2(
        !draft.models.is_empty(),
        r#"<button type="button" class="v2-pw-btn" data-bop="provider_ui::clear_models" data-bop-confirm="确认清空当前列表中的所有模型？（需点击保存配置后生效）">清空列表</button>"#,
        "",
    );
    let disc_notice_html = mux::mux_opt_lazy(
        draft.discover_notice.as_deref(),
        |msg| format!(r#"<div class="v2-pw-banner is-info">{}</div>"#, escape_html(msg)),
        String::new,
    );
    let disc_error_html = mux::mux_opt_lazy(
        draft.discover_error.as_deref(),
        |msg| format!(r#"<div class="v2-pw-banner is-err">{}</div>"#, escape_html(msg)),
        String::new,
    );

    let mut model_rows_html = String::new();
    for model in &visible_models {
        let model_str = model.as_str();
        let m_esc = escape_html(model_str);
        let is_def_model = draft.default_model.trim() == model_str;
        let def_tag = mux::mux2(is_def_model, r#"<span class="v2-pw-pill">默认</span>"#, "");
        let probe_state = store
            .provider_model_probes
            .get(&(probe_key.clone(), model_str.to_string()));
        let is_probing = probe_state.is_some_and(|st| {
            st.status == crate::provider_editor::ProviderModelProbeStatus::Probing
        });
        let probe_cell = render_provider_model_probe_cell(probe_state);
        let set_def_model_btn = mux::mux2_lazy(
            !is_def_model,
            (),
            |_| {
                format!(
                    r#"<button type="button" class="v2-pw-btn is-sm" data-bop="provider_ui::set_default_model" data-bop-arg1="{m_esc}">设为默认</button>"#
                )
            },
            |_| String::new(),
        );
        let probe_btn_lbl = mux::mux2(is_probing, "探活中…", "探活");
        let probe_disabled = mux::mux2(is_probing, " disabled", "");
        model_rows_html.push_str(&format!(
            r#"<div class="v2-pw-model-row" data-model-row="{m_esc}"><div class="v2-pw-model-id-col"><span class="v2-pw-model-id">{m_esc}</span>{def_tag}</div><div class="v2-pw-model-probe-col">{probe_cell}</div><div class="v2-pw-model-ops-col">{set_def_model_btn}<button type="button" class="v2-pw-btn is-sm" data-bop-form="provider-editor-probe-model" data-probe-model="{m_esc}"{probe_disabled}>{probe_btn_lbl}</button><button type="button" class="v2-pw-btn is-sm is-danger" data-bop="provider_ui::remove_model" data-bop-arg1="{m_esc}">删除</button></div></div>"#
        ));
    }
    model_rows_html.push_str(&mux::mux2_lazy(
        visible_models.is_empty(),
        (),
        |_| {
            let empty_msg = mux::mux2(
                draft.models.is_empty(),
                "暂无展示模型。点击「自动拉取模型」获取列表，或直接在上方手动添加模型 ID。",
                "筛选条件下没有匹配的模型，请修改或清空筛选词。",
            );
            format!(r#"<div class="v2-pw-empty">{empty_msg}</div>"#)
        },
        |_| String::new(),
    ));

    format!(
        r#"<div class="v2-pw-editor"><div class="v2-pw-editor-head"><div class="v2-pw-editor-title-wrap"><button type="button" class="v2-pw-btn v2-pw-mobile-back" data-bop="provider_ui::mobile_back_list">‹ 列表</button><h2 class="v2-pw-editor-title">{}</h2>{def_pill}{dirty_pill}{saving_pill}</div><div class="v2-pw-btn-row">{set_def_btn}<button type="button" class="v2-pw-btn" data-bop="provider_ui::toggle_enabled">{toggle_lbl}</button>{reset_btn}{delete_btn}<button type="button" class="v2-pw-btn is-primary" data-bop-form="provider-editor-save"{save_disabled}>{save_lbl}</button></div></div><section class="v2-pw-section"><div class="v2-pw-section-head"><h3 class="v2-pw-section-title">连接与基础配置</h3><span class="v2-pw-hint">修改后需点击「保存配置」写入磁盘</span></div><div class="v2-pw-form-grid"><div class="v2-pw-field"><label class="v2-pw-label" for="input-prov-id">Provider ID</label><input type="text" id="input-prov-id" class="v2-pw-input v2-pw-mono" data-prov-draft-field="id" data-sync-value="1" value="{}" placeholder="例如 rcc-main"{id_readonly} autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false" /></div><div class="v2-pw-field"><label class="v2-pw-label" for="input-prov-label">显示名称</label><input type="text" id="input-prov-label" class="v2-pw-input" data-prov-draft-field="label" data-sync-value="1" value="{}" placeholder="例如 RCC Responses" autocomplete="off" /></div><div class="v2-pw-field"><label class="v2-pw-label" for="input-prov-kind">类型</label><select id="input-prov-kind" class="v2-pw-input" data-prov-draft-field="kind" data-sync-value="1"><option value="http"{}>HTTP / BYOM</option><option value="codex-oauth"{}>Codex OAuth</option><option value="agy"{}>AGY</option><option value="pi"{}>Pi</option></select></div><div class="v2-pw-field"><label class="v2-pw-label" for="input-prov-proto">协议</label><select id="input-prov-proto" class="v2-pw-input" data-prov-draft-field="protocol" data-sync-value="1"><option value="responses"{}>responses (OpenAI / RCC)</option><option value="openai-chat"{}>openai-chat (OpenAI Chat 兼容)</option><option value="anthropic"{}>anthropic (Anthropic Messages)</option><option value="codex-responses"{}>codex-responses (Codex OAuth)</option></select></div><div class="v2-pw-field is-span-2"><label class="v2-pw-label" for="input-prov-base"><span>Base URL</span><span class="v2-pw-hint">支持 Tailscale IP 与 /v1 路径</span></label><input type="url" id="input-prov-base" class="v2-pw-input v2-pw-mono" data-prov-draft-field="base_url" data-sync-value="1" value="{}" placeholder="http://127.0.0.1:4444/v1" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false" /></div><div class="v2-pw-field is-span-2"><label class="v2-pw-label" for="input-prov-key"><span>API Key</span>{key_badge}</label><div class="v2-pw-input-group"><input type="{key_input_type}" id="input-prov-key" class="v2-pw-input v2-pw-mono" data-prov-draft-field="api_key" data-sync-value="1" value="{}" placeholder="{key_placeholder}" autocomplete="new-password" autocapitalize="off" autocorrect="off" spellcheck="false" /><button type="button" class="v2-pw-btn" data-bop="provider_ui::toggle_api_key">{key_toggle_lbl}</button></div></div></div>{oauth_block}<div class="v2-pw-adv-wrap"><button type="button" class="v2-pw-adv-toggle" data-bop="provider_ui::toggle_advanced">{adv_lbl}</button>{adv_html}</div></section><section class="v2-pw-section v2-pw-models-section"><div class="v2-pw-section-head"><div class="v2-pw-models-title-group"><h3 class="v2-pw-section-title">展示模型列表</h3><span class="v2-pw-muted">{model_count_lbl}</span>{default_model_pill}</div><div class="v2-pw-btn-row"><button type="button" class="v2-pw-btn" data-bop-form="provider-editor-discover"{discover_disabled}>{discover_lbl}</button>{clear_models_btn}</div></div>{disc_notice_html}{disc_error_html}<div class="v2-pw-model-tools"><input type="text" id="input-prov-model-filter" class="v2-pw-input" data-prov-draft-field="model_filter" data-sync-value="1" value="{}" placeholder="筛选模型 ID…" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false" /><div class="v2-pw-input-group"><input type="text" id="input-prov-new-model" class="v2-pw-input v2-pw-mono" data-prov-draft-field="new_model_input" data-sync-value="1" value="{}" placeholder="手动添加模型 ID（逗号可批量）" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false" /><button type="button" class="v2-pw-btn" data-bop-form="provider-editor-add-model">+ 添加模型</button></div></div><div class="v2-pw-model-table"><div class="v2-pw-model-head"><span>模型 ID</span><span>单模型探活状态</span><span style="text-align:right;">操作</span></div>{model_rows_html}</div></section></div>"#,
        escape_html(&title_txt),
        escape_html(&draft.id),
        escape_html(&draft.label),
        sel(&draft.kind, "http"),
        sel(&draft.kind, "codex-oauth"),
        sel(&draft.kind, "agy"),
        sel(&draft.kind, "pi"),
        sel(proto_norm, "responses"),
        sel(proto_norm, "openai-chat"),
        sel(proto_norm, "anthropic"),
        sel(proto_norm, "codex-responses"),
        escape_html(&draft.base_url),
        escape_html(&draft.api_key),
        escape_html(&draft.model_filter),
        escape_html(&draft.new_model_input),
    )
}

pub fn render_provider_workbench_page(store: &UiV2AppStore) -> String {
    let host_name = store
        .hosts
        .iter()
        .find(|h| h.host_id == store.conn.connected_host_id)
        .map(|h| h.display_name.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&store.conn.connected_host_id);
    let target_lbl = mux::mux2_owned(
        is_connected_to_local_android(store),
        "本机手机".to_string(),
        format!("远端 · {}", escape_html(host_name)),
    );
    let enabled_cnt = store.provider_pool.iter().filter(|p| p.enabled).count();
    let grid_cls = mux::mux2(
        store.provider_editor.mobile_detail_open,
        "v2-pw-grid is-detail-open",
        "v2-pw-grid",
    );
    let notice_html = mux::mux_opt_lazy(
        store.remote_flags.status_error_notice.as_deref(),
        |msg| format!(r#"<div class="v2-pw-banner is-err">{}</div>"#, escape_html(msg)),
        || {
            mux::mux_opt_lazy(
                store.remote_flags.status_notice.as_deref(),
                |msg| format!(r#"<div class="v2-pw-banner is-info">{}</div>"#, escape_html(msg)),
                String::new,
            )
        },
    );
    let list_html = render_provider_workbench_list(store);
    let editor_html = render_provider_workbench_editor(store);
    format!(
        r#"<div class="v2-pw-shell" id="ha-provider-workspace"><div class="v2-pw-topbar"><div class="v2-pw-topbar-left"><h1 class="v2-pw-title">Provider 连接池与模型管理</h1><span class="v2-pw-muted">当前配置：{target_lbl} · 已启用 {enabled_cnt} 个</span></div><div class="v2-pw-btn-row"><button type="button" class="v2-pw-btn" data-route="nav.settings.client">‹ 系统设置</button><button type="button" class="v2-pw-btn" data-server-tab="routing">角色路由 ›</button><button type="button" class="v2-pw-btn" data-bop="provider:all:health_probe">全部探活</button><button type="button" class="v2-pw-btn is-primary" data-bop="provider_ui::new_provider">+ 添加 Provider</button></div></div>{notice_html}<div class="{grid_cls}">{list_html}{editor_html}</div></div>"#
    )
}

fn render_providers_pool_page(store: &UiV2AppStore) -> String {
    let host_name = store
        .hosts
        .iter()
        .find(|h| h.host_id == store.conn.connected_host_id)
        .map(|h| h.display_name.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&store.conn.connected_host_id);
    let target_lbl = mux::mux2_owned(
        is_connected_to_local_android(store),
        "本机手机".to_string(),
        format!("远端 · {}", escape_html(host_name)),
    );
    let enabled_cnt = store.provider_pool.iter().filter(|p| p.enabled).count();
    let mut out = format!(
        r#"<div class="context-notice-pill" style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:8px;font-size:11.5px;color:var(--text-2);"><span>当前配置：<strong style="color:var(--text);">{target_lbl}</strong> · 已启用 {enabled_cnt} 个 Provider</span><span style="display:inline-flex;gap:6px;flex-shrink:0;"><button type="button" class="mini-pill-action" data-server-tab="routing">角色路由 ›</button></span></div>"#
    );
    out.push_str(&render_pool_tab(store));
    out
}

fn render_providers_routing_page(store: &UiV2AppStore) -> String {
    let mut out = String::from(
        r#"<div class="context-notice-pill" style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:8px;font-size:11.5px;color:var(--text-2);"><span>按角色配置默认模型、推理强度与失败回退</span><button type="button" class="mini-pill-action" data-server-tab="providers">‹ 连接池</button></div>"#,
    );
    out.push_str(&render_routing_tab(store));
    out
}

fn render_settings_nodes_page(store: &UiV2AppStore) -> String {
    render_endpoint_account_chip_with_bootstrap(
        &store.conn,
        &store.hosts,
        store.auth_issue,
        Some(&store.bootstrap),
    )
}

fn render_settings_mcp_page(store: &UiV2AppStore) -> String {
    render_mcp_picker_chip(
        &store.mcp_servers,
        &store.mcp_candidates,
        &store.selected_mcp_servers,
        true,
    )
}

fn render_settings_background_page(_store: &UiV2AppStore) -> String {
    render_background_tools_sub_tab()
}

fn render_settings_subpage(store: &UiV2AppStore) -> String {
    let is_remote_only = is_remote_ui_only_client(&store.bootstrap);
    let is_harmony = store.bootstrap.platform == ClientPlatform::Harmony;
    let raw_tab = store.drawer.settings_server_tab.as_str();
    let requested = mux::mux2(raw_tab.is_empty(), "providers", raw_tab);
    let is_blocked_for_remote = is_remote_only
        && (matches!(
            requested,
            "sandbox" | "storage" | "vscreen" | "mobile" | "background"
        ) || (is_harmony && requested == "ota"));
    let android_surface =
        is_storage_bridge_client(&store.bootstrap) || is_android_local_host_mode(&store.bootstrap);
    let is_blocked_for_desktop = !android_surface
        && matches!(
            requested,
            "sandbox" | "storage" | "vscreen" | "mobile" | "background"
        );
    let is_blocked = is_blocked_for_remote || is_blocked_for_desktop;
    let sub = mux::mux2(is_blocked, "nodes", requested);
    let page_title = mux::mux2(
        is_blocked && requested != "nodes" && sub == "nodes",
        mux::mux2(is_blocked_for_remote, "远端节点连接", "仅 Android 客户端可用"),
        lookup_settings_page_title(sub),
    );
    let renderers: [(&str, fn(&UiV2AppStore) -> String); 15] = [
        ("nodes", render_settings_nodes_page),
        ("zterm", render_zterm_remote_card),
        ("providers", render_providers_pool_page),
        ("routing", render_providers_routing_page),
        ("mcp", render_settings_mcp_page),
        ("channels", render_channels_sub_tab),
        ("sandbox", render_proot_sandbox_card),
        ("storage", render_android_storage_policy_section),
        ("vscreen", render_vscreen_security_card),
        ("mobile", render_vscreen_security_card),
        ("safety", render_safety_sub_tab),
        ("background", render_settings_background_page),
        ("ota", render_ota_sub_tab),
        ("plugins", render_plugins_sub_tab),
        ("appearance", render_appearance_sub_tab),
    ];
    let body = renderers
        .iter()
        .find(|(key, _)| *key == sub)
        .map(|(_, render)| (*render)(store))
        .unwrap_or_else(|| render_providers_pool_page(store));
    format!(
        r#"<div class="v2-settings-subhead"><button type="button" class="v2-settings-back-btn" data-s-layer="client" aria-label="返回设置">‹ 设置</button><div class="v2-settings-subhead-title">{}</div></div><div class="v2-settings-subbody">{body}</div>"#,
        escape_html(page_title),
    )
}

fn emit_settings_html(vm: SettingsViewModel<'_>) -> Result<String, String> {
    let store = vm.store;
    Ok(mux::mux2_lazy(
        vm.layer == SettingsLayer::ClientConnectionAndAccount,
        (),
        |_| render_settings_home(store),
        |_| render_settings_subpage(store),
    ))
}

#[derive(Clone, Copy)]
pub struct DualLayerSettingsReq<'a>(pub &'a UiV2AppStore);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for DualLayerSettingsReq<'a> {
    type Output = SettingsViewModel<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        project_settings_vm(req.0)
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for SettingsViewModel<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, vm: Self) -> Result<String, String> {
        emit_settings_html(vm)
    }
}

pub const CHIP_CHAIN_UI_V2_DUAL_LAYER_SETTINGS_CIRCUIT: ChipChainSpec<2> = ChipChainSpec::new(
    "UiV2DualLayerSettingsCircuit",
    "ui_v2_store_ref",
    "dual_settings_html",
    [
        ChipStepSpec::new("ui_l0_view_guard", "ui_v2_store_ref", "dual_settings_vm", Effect::Pure),
        ChipStepSpec::new("ui_l0_dom_projection", "dual_settings_vm", "dual_settings_html", Effect::Pure),
    ],
);

pub fn ui_v2_dual_layer_settings_circuit<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, DualLayerSettingsReq<'a>, String> {
    Chain2::new(
        &CHIP_CHAIN_UI_V2_DUAL_LAYER_SETTINGS_CIRCUIT,
        ui_l0_view_guard,
        ui_l0_dom_projection,
    )
}

pub fn render_dual_layer_settings_chip(store: &UiV2AppStore) -> Result<String, String> {
    ui_v2_dual_layer_settings_circuit()
        .run(&UI_V2_CHIP_POLICY_TABLE, DualLayerSettingsReq(store))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::UiV2Action;

    #[test]
    fn renders_both_client_connection_layer_and_remote_server_provider_mcp_ota_layer() {
        let mut store = UiV2AppStore::new(392);
        store
            .apply_action(UiV2Action::SetSettingsLayer {
                layer: SettingsLayer::ClientConnectionAndAccount,
            })
            .unwrap();
        let home_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(home_html.contains("v2-settings-home"));
        assert!(home_html.contains("连接与节点"));
        assert!(home_html.contains("模型与 Provider"));
        assert!(home_html.contains("Agent 运行时"));
        assert!(home_html.contains("权限与设备控制"));
        assert!(home_html.contains("后台、更新与外观"));
        assert!(!home_html.contains("data-bop-form="));

        store
            .apply_action(UiV2Action::SetServerSettingsTab { tab: "nodes".into() })
            .unwrap();
        let nodes_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(nodes_html.contains("v2-settings-back-btn"));
        assert!(nodes_html.contains("Tailscale"));
        assert!(nodes_html.contains("登录账号：fanzhang"));

        store
            .apply_action(UiV2Action::SetServerSettingsTab { tab: "providers".into() })
            .unwrap();
        assert_eq!(store.active_center_tab, "providers");
        assert!(!store.drawer.drawer_open);
        let srv_providers = render_provider_workbench_page(&store);
        assert!(srv_providers.contains("id=\"ha-provider-workspace\""));
        assert!(srv_providers.contains("Provider 连接池与模型管理"));
        assert!(!srv_providers.contains("input-role-prov"));

        store
            .apply_action(UiV2Action::SetServerSettingsTab { tab: "routing".into() })
            .unwrap();
        let srv_routing = render_dual_layer_settings_chip(&store).unwrap();
        assert!(srv_routing.contains("v2-prov-table"));

        store
            .apply_action(UiV2Action::SetServerSettingsTab { tab: "providers".into() })
            .unwrap();
        crate::live_sync::on_generic_backend_op(&mut store, "provider_ui", "pool_add", "open_cell", "", "", "");
        let srv_pool_add = render_provider_workbench_page(&store);
        assert!(srv_pool_add.contains("id=\"ha-provider-workspace\""));
        assert!(srv_pool_add.contains("data-bop-form=\"provider-editor-save\""));

        for sub in ["mcp", "channels", "safety", "ota", "appearance"] {
            store
                .apply_action(UiV2Action::SetServerSettingsTab { tab: sub.into() })
                .unwrap();
            let sub_html = render_dual_layer_settings_chip(&store).unwrap();
            if sub == "mcp" {
                assert!(sub_html.contains("data-bop-form=\"mcp-upsert\""));
            }
            if sub == "safety" {
                assert!(sub_html.contains("本地机器密码保险箱"));
            }
            if sub == "appearance" {
                assert!(sub_html.contains("ha-debug-toggle"));
            }
            assert!(!sub_html.contains("3b82f6"));
        }
    }

    #[test]
    fn renders_android_storage_policy_only_when_storage_bridge_enabled_and_supports_byom_hints() {
        use crate::ops::{ClientBootstrap, ClientCapabilities, ClientPlatform};

        let mut store = UiV2AppStore::new(392);
        store
            .apply_action(UiV2Action::SetSettingsLayer {
                layer: SettingsLayer::ClientConnectionAndAccount,
            })
            .unwrap();
        let desktop_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(!desktop_html.contains("外部目录挂载（SAF）与白名单"));

        store.bootstrap = ClientBootstrap {
            protocol_version: 1,
            platform: ClientPlatform::Android,
            mode: "local-host-and-ui".to_string(),
            capabilities: ClientCapabilities {
                remote_ui_only: false,
                can_host_local_daemon: true,
                supports_endpoint_switcher: true,
                supports_storage_bridge: true,
                ..ClientCapabilities::default()
            },
            active_endpoint: "http://127.0.0.1:10086".to_string(),
            endpoints: Vec::new(),
            app_version_name: None,
        };
        store.conn.profile = ConnProfileKind::Localhost;
        store.android_storage_policy.permission_granted = true;
        store.android_storage_policy.writable_allowlist =
            vec!["/storage/emulated/0/Download".to_string()];
        let android_home = render_dual_layer_settings_chip(&store).unwrap();
        assert!(android_home.contains("存储与文件"));
        assert!(android_home.contains("外部目录挂载（SAF）与白名单"));
        assert!(android_home.contains("Shizuku 提权与无障碍"));
        assert!(android_home.contains("本地 Linux 环境（PRoot Alpine）"));
        assert!(!android_home.contains("data-bop-form="));

        store
            .apply_action(UiV2Action::SetServerSettingsTab {
                tab: "safety".into(),
            })
            .unwrap();
        let safety_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(safety_html.contains("Android 系统权限向导"));
        assert!(!safety_html.contains("外部存储与写入目录白名单"));

        store
            .apply_action(UiV2Action::SetServerSettingsTab {
                tab: "storage".into(),
            })
            .unwrap();
        let android_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(android_html.contains("外部存储与写入目录白名单"));
        assert!(android_html.contains("已授权所有文件访问"));
        assert!(android_html.contains("/storage/emulated/0/Download"));
        assert!(android_html.contains(
            r#"data-bop="android:local:remove_storage_allowlist" data-bop-arg1="/storage/emulated/0/Download""#
        ));
        assert!(android_html.contains("data-bop-form=\"android-storage-allowlist-add\""));

        store.live_sync_enabled = true;
        store.live_base_url = "http://127.0.0.1:10086".to_string();
        store.pending_http_effects.clear();
        crate::live_sync::on_settings_opened(&mut store);
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.tag == "android_storage_policy"
                && e.request.url.contains("api/android/storage-policy")));
        store.pending_http_effects.clear();
        crate::live_sync::ingest_http_response(
            &mut store,
            "android_storage_policy",
            200,
            "application/json",
            r#"{"readOnlyByDefault":true,"rootEnabled":false,"permissionGranted":false,"downloadReadable":true,"writableAllowlist":["/storage/emulated/0/Documents"]}"#,
        );
        assert!(store.android_storage_policy.loaded);
        assert!(!store.android_storage_policy.permission_granted);
        assert!(store.android_storage_policy.download_readable);
        assert_eq!(
            store.android_storage_policy.writable_allowlist,
            vec!["/storage/emulated/0/Documents".to_string()]
        );
        crate::live_sync::on_generic_backend_op(
            &mut store,
            "android",
            "local",
            "add_storage_allowlist",
            "/storage/emulated/0/Download",
            "",
            "",
        );
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.tag == "put:android_storage_policy"
                && e.request.url.contains("api/android/storage-policy")));
        crate::live_sync::on_generic_backend_op(
            &mut store,
            "android",
            "local",
            "restart_daemon",
            "",
            "",
            "",
        );
        assert!(store
            .pending_bridge_commands
            .contains(&crate::ops::BridgeCommand::RestartLocalDaemon));

        store
            .apply_action(UiV2Action::SetSettingsLayer {
                layer: SettingsLayer::RemoteServerAndProviders,
            })
            .unwrap();
        store
            .apply_action(UiV2Action::SetServerSettingsTab {
                tab: "providers".into(),
            })
            .unwrap();
        crate::live_sync::on_generic_backend_op(&mut store, "provider_ui", "pool_add", "open_cell", "", "", "");
        let byom_html = render_provider_workbench_page(&store);
        assert!(byom_html.contains("id=\"ha-provider-workspace\""));
        assert!(byom_html.contains("BYOM"));
        assert!(byom_html.contains("RCC"));
        assert!(byom_html.contains("openai-chat"));
        assert!(byom_html.contains("responses"));
        assert!(byom_html.contains("anthropic"));
        assert!(byom_html.contains("provider_ui::toggle_api_key"));
        assert!(byom_html.contains("data-bop-form=\"provider-editor-save\""));
        assert!(byom_html.contains("data-bop-form=\"provider-editor-discover\""));
    }

    #[test]
    fn zterm_standalone_login_target_selection_and_exec_output_projection() {
        let mut store = UiV2AppStore::new(392);
        store.live_sync_enabled = true;
        store.live_base_url = "http://127.0.0.1:10086".to_string();
        store
            .apply_action(UiV2Action::SetServerSettingsTab {
                tab: "zterm".into(),
            })
            .unwrap();

        let logged_out_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(logged_out_html.contains("跨机账号与远端机器（ZTerm）"));
        assert!(logged_out_html.contains("未登录"));
        assert!(logged_out_html.contains("data-bop-form=\"zterm-login\""));
        assert!(logged_out_html.contains("id=\"input-zterm-relay-url\""));
        assert!(logged_out_html.contains("id=\"input-zterm-username\""));
        assert!(logged_out_html.contains("id=\"input-zterm-password\""));

        store.pending_http_effects.clear();
        crate::live_sync::on_settings_opened(&mut store);
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.tag == "zterm_status" && e.request.url.ends_with("/api/zterm/status")));
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.tag == "zterm_machines" && e.request.url.ends_with("/api/zterm/machines")));

        store.pending_http_effects.clear();
        crate::live_sync::on_generic_backend_op(
            &mut store,
            "zterm",
            "local",
            "login",
            "https://relay.example.com",
            "alice",
            "s3cr3t",
        );
        let login_eff = store
            .pending_http_effects
            .iter()
            .find(|e| e.tag == "op:zterm.login")
            .expect("login effect");
        assert!(login_eff.request.url.ends_with("/api/zterm/login"));

        crate::live_sync::ingest_http_response(
            &mut store,
            "op:zterm.login",
            200,
            "application/json",
            r#"{"ok":true,"authMode":"standalone_relay","loggedIn":true,"relayBaseUrl":"https://relay.example.com","user":{"username":"alice"}}"#,
        );
        assert_eq!(store.zterm_state.auth_mode, ZTermAuthMode::StandaloneRelay);
        assert!(store.zterm_state.logged_in);
        assert_eq!(store.zterm_state.username, "alice");

        crate::live_sync::ingest_http_response(
            &mut store,
            "zterm_machines",
            200,
            "application/json",
            r#"{"ok":true,"authMode":"standalone_relay","daemonAvailable":false,"loggedIn":true,"localDeviceId":"android-1","machines":[{"deviceId":"android-1","deviceName":"Phone","platform":"android","shellKind":"sh","online":true,"isLocal":true},{"deviceId":"mac-studio","deviceName":"Mac Studio","platform":"darwin","shellKind":"zsh","online":true,"isLocal":false,"tailscaleUrl":"http://100.88.1.2:10086"},{"deviceId":"linux-box","deviceName":"Linux Box","platform":"linux","shellKind":"bash","online":true,"isLocal":false,"lanUrl":"http://192.168.1.9:10086"}]}"#,
        );
        assert_eq!(store.zterm_state.selected_device_id, "mac-studio");
        assert_eq!(store.zterm_state.selected_device_name, "Mac Studio");

        crate::live_sync::on_generic_backend_op(
            &mut store,
            "zterm",
            "linux-box",
            "select_target",
            "",
            "",
            "",
        );
        assert_eq!(store.zterm_state.selected_device_id, "linux-box");
        assert_eq!(store.zterm_state.selected_device_name, "Linux Box");

        store.pending_http_effects.clear();
        crate::live_sync::on_generic_backend_op(
            &mut store,
            "zterm",
            "",
            "run_exec",
            "uname -a",
            "30",
            "",
        );
        assert!(store.zterm_state.exec_in_flight);
        let exec_eff = store
            .pending_http_effects
            .iter()
            .find(|e| e.tag == "op:zterm.exec")
            .expect("exec effect");
        assert!(exec_eff.request.url.ends_with("/api/zterm/exec"));
        let exec_body = exec_eff.request.body_json.as_deref().unwrap_or("");
        assert!(exec_body.contains("\"device\":\"linux-box\""));
        assert!(exec_body.contains("\"command\":\"uname -a\""));
        assert!(exec_body.contains("\"timeoutSecs\":30"));

        crate::live_sync::ingest_http_response(
            &mut store,
            "op:zterm.exec",
            200,
            "application/json",
            r#"{"ok":true,"device":"linux-box","exitCode":0,"timedOut":false,"durationMs":42,"stdout":"Linux box 6.8","stderr":"warn line","routeUsed":"direct_peer_http"}"#,
        );
        assert!(!store.zterm_state.exec_in_flight);
        let last = store.zterm_state.last_exec.as_ref().expect("last_exec");
        assert!(last.ok);
        assert_eq!(last.exit_code, Some(0));
        assert_eq!(last.route_used, "direct_peer_http");
        assert_eq!(last.stdout, "Linux box 6.8");
        assert_eq!(last.stderr, "warn line");

        let logged_in_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(logged_in_html.contains("中继已登录"));
        assert!(logged_in_html.contains("alice"));
        assert!(logged_in_html.contains("Mac Studio"));
        assert!(logged_in_html.contains("Linux Box"));
        assert!(logged_in_html.contains("http://100.88.1.2:10086"));
        assert!(logged_in_html.contains("Linux box 6.8"));
        assert!(logged_in_html.contains("warn line"));
        assert!(logged_in_html.contains("exit=0"));
        assert!(logged_in_html.contains("route=direct_peer_http"));

        crate::live_sync::ingest_http_response(
            &mut store,
            "zterm_status",
            200,
            "application/json",
            r#"{"ok":true,"authMode":"daemon","daemonAvailable":true,"loggedIn":true,"username":"bob"}"#,
        );
        let daemon_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(daemon_html.contains("本机已连接"));

        crate::live_sync::ingest_http_response(
            &mut store,
            "op:zterm.logout",
            200,
            "application/json",
            r#"{"ok":true,"authMode":"logged_out","loggedIn":false}"#,
        );
        assert!(!store.zterm_state.logged_in);
        assert_eq!(store.zterm_state.auth_mode, ZTermAuthMode::LoggedOut);
        assert!(store.zterm_state.machines.is_empty());
        assert!(store.zterm_state.last_exec.is_none());
    }

    #[test]
    fn vscreen_security_mode_toggle_conflict_banner_and_preview_state() {
        use crate::ops::{ClientBootstrap, ClientCapabilities, ClientPlatform};

        let mut store = UiV2AppStore::new(392);
        store.live_sync_enabled = true;
        store.live_base_url = "http://127.0.0.1:10086".to_string();
        store.bootstrap = ClientBootstrap {
            protocol_version: 1,
            platform: ClientPlatform::Android,
            mode: "local-host-and-ui".to_string(),
            capabilities: ClientCapabilities {
                remote_ui_only: false,
                can_host_local_daemon: true,
                supports_endpoint_switcher: true,
                supports_storage_bridge: true,
                ..ClientCapabilities::default()
            },
            active_endpoint: "http://127.0.0.1:10086".to_string(),
            endpoints: Vec::new(),
            app_version_name: None,
        };
        store.conn.profile = ConnProfileKind::Localhost;
        store
            .apply_action(UiV2Action::SetSettingsLayer {
                layer: SettingsLayer::RemoteServerAndProviders,
            })
            .unwrap();
        store
            .apply_action(UiV2Action::SetServerSettingsTab {
                tab: "mobile".into(),
            })
            .unwrap();

        let init_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(init_html.contains("手机控制与后台虚拟屏"));
        assert!(init_html.contains("主力机分级确认"));
        assert!(init_html.contains("未激活"));
        assert!(init_html.contains("data-bop=\"vscreen:local:toggle_security_mode\""));
        assert!(init_html.contains("data-bop=\"vscreen:local:create\""));

        store.pending_http_effects.clear();
        crate::live_sync::on_settings_opened(&mut store);
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.tag == "vscreen_security" && e.request.url.ends_with("/api/android/device-security")));
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.tag == "vscreen_status" && e.request.url.ends_with("/api/vscreen/status")));

        store.pending_http_effects.clear();
        crate::live_sync::on_generic_backend_op(
            &mut store,
            "vscreen",
            "local",
            "toggle_security_mode",
            "",
            "",
            "",
        );
        assert_eq!(
            store.vscreen_state.security_mode,
            MobileDeviceSecurityMode::SpareUnattended
        );
        let put_eff = store
            .pending_http_effects
            .iter()
            .find(|e| e.tag == "put:vscreen_security")
            .expect("put security effect");
        assert!(put_eff.request.url.ends_with("/api/android/device-security"));
        assert!(put_eff
            .request
            .body_json
            .as_deref()
            .unwrap_or("")
            .contains("\"securityMode\":\"spare_unattended\""));

        crate::live_sync::ingest_http_response(
            &mut store,
            "put:vscreen_security",
            200,
            "application/json",
            r#"{"ok":true,"config":{"securityMode":"spare_unattended","allowRemoteControl":true,"preferredChannel":"auto","extraBlockedPackages":["com.example.bank"]}}"#,
        );
        assert_eq!(
            store.vscreen_state.security_mode,
            MobileDeviceSecurityMode::SpareUnattended
        );
        assert!(store.vscreen_state.allow_remote_control);

        crate::live_sync::ingest_http_response(
            &mut store,
            "vscreen_status",
            200,
            "application/json",
            r#"{"ok":true,"channel":"shizuku_adb","display0Package":"com.android.launcher3","conflictPaused":false,"displays":[{"displayId":7,"width":720,"height":1280,"dpi":320,"name":"ha_vscreen","packageName":"com.example.app"}]}"#,
        );
        assert_eq!(store.vscreen_state.channel, "shizuku_adb");
        assert_eq!(store.vscreen_state.active_display_id, Some(7));

        store.pending_http_effects.clear();
        crate::live_sync::on_generic_backend_op(&mut store, "vscreen", "7", "observe", "", "", "");
        let obs_eff = store
            .pending_http_effects
            .iter()
            .find(|e| e.tag == "op:vscreen.observe")
            .expect("observe effect");
        assert!(obs_eff.request.url.ends_with("/api/vscreen/observe"));

        crate::live_sync::ingest_http_response(
            &mut store,
            "op:vscreen.observe",
            200,
            "application/json",
            r#"{"ok":true,"displayId":7,"packageName":"com.example.app","display0Package":"com.android.launcher3","screenshotJpegBase64":"data:image/jpeg;base64,/9j/4AAQSkZJRg==","uiTree":"<node/>"}"#,
        );
        assert_eq!(
            store.vscreen_state.last_screenshot_jpeg_base64.as_deref(),
            Some("/9j/4AAQSkZJRg==")
        );
        let preview_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(preview_html.contains("备用机无人值守托管"));
        assert!(preview_html.contains("Shizuku+ADB"));
        assert!(preview_html.contains(r#"<img src="data:image/jpeg;base64,/9j/4AAQSkZJRg==""#));

        crate::live_sync::ingest_http_response(
            &mut store,
            "op:vscreen.launch_app",
            200,
            "application/json",
            r#"{"ok":false,"displayId":7,"packageName":"com.example.app","display0Package":"com.example.app","conflictPaused":true,"decision":"pause_notify","blockedReason":"display0_conflict"}"#,
        );
        let conflict_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(conflict_html.contains("冲突暂停：前台正在使用目标应用"));
        assert!(conflict_html.contains("display0_conflict"));

        store.pending_http_effects.clear();
        crate::live_sync::on_generic_backend_op(
            &mut store,
            "vscreen",
            "7",
            "tap",
            "120",
            "340",
            "com.example.app",
        );
        let tap_eff = store
            .pending_http_effects
            .iter()
            .find(|e| e.tag == "op:vscreen.tap")
            .expect("tap effect");
        assert!(tap_eff.request.url.ends_with("/api/vscreen/act"));
        let tap_body = tap_eff.request.body_json.as_deref().unwrap_or("");
        assert!(tap_body.contains("\"action\":\"tap\""));
        assert!(tap_body.contains("\"x\":120"));
        assert!(tap_body.contains("\"y\":340"));

        crate::live_sync::ingest_http_response(
            &mut store,
            "op:vscreen.tap",
            403,
            "application/json",
            r#"{"ok":false,"decision":"deny","blockedReason":"payment_package_hard_deny"}"#,
        );
        let deny_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(deny_html.contains("安全策略 / 虚拟屏阻断"));
        assert!(deny_html.contains("payment_package_hard_deny"));

        crate::live_sync::on_generic_backend_op(&mut store, "vscreen", "peer-phone-2", "select_target", "", "", "");
        assert_eq!(store.vscreen_state.target_device, "peer-phone-2");
        assert!(store.pending_http_effects.iter().any(|e| {
            e.tag == "vscreen_status" && e.request.url.contains("targetDevice=peer-phone-2")
        }));
        crate::live_sync::ingest_http_response(
            &mut store,
            "op:vscreen.destroy",
            200,
            "application/json",
            r#"{"ok":true,"displayId":7}"#,
        );
        assert!(store.vscreen_state.active_display_id.is_none());
        assert!(store.vscreen_state.last_screenshot_jpeg_base64.is_none());
    }

    #[test]
    fn proot_sandbox_status_projection_toggle_and_exec_runner() {
        use crate::ops::{ClientBootstrap, ClientCapabilities, ClientPlatform};

        let mut store = UiV2AppStore::new(392);
        store
            .apply_action(UiV2Action::SetSettingsLayer {
                layer: SettingsLayer::RemoteServerAndProviders,
            })
            .unwrap();
        store
            .apply_action(UiV2Action::SetServerSettingsTab {
                tab: "sandbox".into(),
            })
            .unwrap();
        store.bootstrap = ClientBootstrap {
            protocol_version: 1,
            platform: ClientPlatform::Android,
            mode: "local-host-and-ui".to_string(),
            capabilities: ClientCapabilities {
                remote_ui_only: false,
                can_host_local_daemon: true,
                supports_endpoint_switcher: true,
                supports_storage_bridge: true,
                ..ClientCapabilities::default()
            },
            active_endpoint: "http://127.0.0.1:10086".to_string(),
            endpoints: Vec::new(),
            app_version_name: None,
        };
        store.conn.profile = ConnProfileKind::Localhost;
        store.live_sync_enabled = true;
        store.live_base_url = "http://127.0.0.1:10086".to_string();

        let initial_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(initial_html.contains("本地 Linux 环境"));
        assert!(initial_html.contains("未安装"));
        assert!(initial_html.contains("data-bop=\"sandbox:local:install\""));
        assert!(initial_html.contains("data-bop-form=\"sandbox-exec\""));

        store.pending_http_effects.clear();
        crate::live_sync::on_settings_opened(&mut store);
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.tag == "sandbox_status"
                && e.request.url.ends_with("/api/android/sandbox/status")));

        crate::live_sync::ingest_http_response(
            &mut store,
            "sandbox_status",
            200,
            "application/json",
            r#"{"ok":true,"installed":true,"enabled":false,"alpineVersion":"3.21.3","shellMode":"system_sh","executionMode":"native_lib","roEnforcement":"pdp_policy_wrapper","bindMounts":[{"hostPath":"/data/user/0/ai.humanagent.remote/files/humanagent","guestPath":"/workspace","readOnly":false,"reason":"private_workspace_rw"},{"hostPath":"/storage/emulated/0","guestPath":"/mnt/sdcard","readOnly":true,"reason":"external_storage_default_ro"}]}"#,
        );
        let ready_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(ready_html.contains("已就绪（未启用）"));
        assert!(ready_html.contains("/mnt/sdcard [RO]"));
        assert!(ready_html.contains("data-bop=\"sandbox:local:toggle\""));

        store.pending_http_effects.clear();
        store.pending_bridge_commands.clear();
        crate::live_sync::on_generic_backend_op(&mut store, "sandbox", "local", "toggle", "", "", "");
        assert!(store.sandbox_state.enabled);
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.tag == "op:sandbox.toggle"
                && e.request.url.ends_with("/api/android/sandbox/toggle")));
        assert!(store
            .pending_bridge_commands
            .contains(&crate::ops::BridgeCommand::ToggleSandbox { enabled: true }));

        crate::live_sync::ingest_http_response(
            &mut store,
            "op:sandbox.toggle",
            200,
            "application/json",
            r#"{"ok":true,"installed":true,"enabled":true,"alpineVersion":"3.21.3","shellMode":"proot","executionMode":"native_lib","roEnforcement":"pdp_policy_wrapper","bindMounts":[]}"#,
        );
        let active_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(active_html.contains("运行中"));
        assert!(active_html.contains("shellMode=proot"));

        store.pending_http_effects.clear();
        crate::live_sync::on_generic_backend_op(
            &mut store,
            "sandbox",
            "local",
            "run_exec",
            "uname -a",
            "",
            "",
        );
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.tag == "op:sandbox.exec"
                && e.request.url.ends_with("/api/android/sandbox/exec")));
        crate::live_sync::ingest_http_response(
            &mut store,
            "op:sandbox.exec",
            200,
            "application/json",
            r#"{"ok":true,"shellMode":"proot","fallback":false,"command":"uname -a","exitCode":0,"durationMs":12,"stdout":"Linux alpine aarch64","stderr":""}"#,
        );
        let exec_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(exec_html.contains("Linux alpine aarch64"));
        assert!(exec_html.contains("shell=proot"));
    }

    #[test]
    fn route_nav_settings_client_hydrates_sandbox_storage_and_providers() {
        let mut store = UiV2AppStore::new(390);
        store.live_sync_enabled = true;
        use crate::ops::{ClientBootstrap, ClientCapabilities, ClientPlatform};
        store.bootstrap = ClientBootstrap {
            protocol_version: 1,
            platform: ClientPlatform::Android,
            mode: "local-host-and-ui".to_string(),
            capabilities: ClientCapabilities {
                remote_ui_only: false,
                can_host_local_daemon: true,
                supports_endpoint_switcher: true,
                supports_storage_bridge: true,
                ..ClientCapabilities::default()
            },
            active_endpoint: "http://127.0.0.1:10086".to_string(),
            endpoints: Vec::new(),
            app_version_name: None,
        };
        store.pending_http_effects.clear();
        store
            .apply_action(crate::store::UiV2Action::Route {
                action_key: "nav.settings.client".into(),
            })
            .unwrap();
        let tags: Vec<&str> = store
            .pending_http_effects
            .iter()
            .map(|e| e.tag.as_str())
            .collect();
        for required in [
            "providers_config",
            "android_storage_policy",
            "sandbox_status",
            "zterm_status",
            "vscreen_status",
        ] {
            assert!(
                tags.contains(&required),
                "nav.settings.client must hydrate {required}; got {tags:?}"
            );
        }
    }

    #[test]
    fn mobile_exec_drawer_renders_screen_shell_and_browser_tabs() {
        let mut store = UiV2AppStore::new(390);
        let desktop_html = render_mobile_exec_drawer(&store);
        assert!(
            desktop_html.contains("仅在本机 Android 客户端可用"),
            "desktop hosts must not render Android-only vscreen / PRoot controls: {desktop_html}"
        );
        assert!(!desktop_html.contains(r#"data-mobile-exec-tab="screen""#));
        store.bootstrap.platform = crate::ops::ClientPlatform::Android;
        store.mobile_exec.a11y_connected = true;
        store.mobile_exec.a11y_shizuku_ready = true;
        store.mobile_exec.a11y_foreground_pkg = "com.android.settings".into();
        store.mobile_exec.a11y_last_action_msg = "已连接".into();
        store.mobile_exec.a11y_screenshot_b64 = Some("iVBORw0KGgo=".into());

        let screen_html = render_mobile_exec_drawer(&store);
        assert!(screen_html.contains(r#"data-mobile-exec-tab="screen""#));
        assert!(screen_html.contains(r#"data-bop="a11y:local:status""#));
        assert!(screen_html.contains(r#"data-bop="a11y:local:screenshot""#));
        assert!(screen_html.contains(r#"data-bop="a11y:local:back""#));
        assert!(screen_html.contains(r#"data-bop="a11y:local:home""#));
        assert!(screen_html.contains(r#"data-bop="a11y:local:recents""#));
        assert!(screen_html.contains(r#"data-bop-form="a11y-launch""#));
        assert!(screen_html.contains(r#"id="input-a11y-launch-pkg""#));
        assert!(screen_html.contains("data:image/png;base64,iVBORw0KGgo="));
        assert!(screen_html.contains("com.android.settings"));

        store.mobile_exec.active_tab = "shell".into();
        let shell_html = render_mobile_exec_drawer(&store);
        assert!(shell_html.contains(r#"id="input-sandbox-exec-cmd""#));

        store.mobile_exec.active_tab = "browser".into();
        store.mobile_exec.browser_tab_count = 3;
        store.mobile_exec.browser_last_msg = "搜索完成".into();
        store.mobile_exec.browser_screenshot_b64 = Some("/9j/4AAQ".into());
        store.mobile_exec.browser_results.push(crate::store::AndroidBrowserSearchResult {
            title: "Example".into(),
            url: "https://example.com".into(),
            snippet: "A sample result".into(),
        });
        store.bootstrap.platform = crate::ops::ClientPlatform::Android;
        let browser_html = render_mobile_exec_drawer(&store);
        assert!(browser_html.contains(r#"data-bop-form="android-browser-search""#));
        assert!(browser_html.contains(r#"data-bop-form="android-browser-open""#));
        assert!(browser_html.contains(r#"id="input-android-browser-query""#));
        assert!(browser_html.contains(r#"data-android-cmd="openBrowser""#));
        assert!(browser_html.contains(r#"data-bop="android_browser:local:open" data-bop-arg1="https://example.com""#));
        assert!(browser_html.contains("data:image/jpeg;base64,/9j/4AAQ"));
    }

    #[test]
    fn harmony_settings_declutters_local_and_ota_while_android_shows_client_upgrade_check() {
        use crate::ops::{ClientBootstrap, ClientCapabilities};

        let mut store = UiV2AppStore::new(390);
        store.bootstrap = ClientBootstrap {
            protocol_version: 1,
            platform: ClientPlatform::Harmony,
            mode: "remote-ui-only".to_string(),
            capabilities: ClientCapabilities {
                remote_ui_only: true,
                can_host_local_daemon: false,
                supports_endpoint_switcher: true,
                ..ClientCapabilities::default()
            },
            active_endpoint: "http://100.88.14.22:10086".to_string(),
            endpoints: Vec::new(),
            app_version_name: Some("0.1.14".to_string()),
        };
        store.drawer.settings_layer = SettingsLayer::ClientConnectionAndAccount;
        let harmony_home = render_dual_layer_settings_chip(&store).unwrap();
        assert!(harmony_home.contains("远端节点连接"));
        assert!(harmony_home.contains("Provider 连接池"));
        assert!(harmony_home.contains("角色路由与回退"));
        assert!(harmony_home.contains("外观与调试"));
        assert!(harmony_home.contains(r#"<details class="v2-settings-section""#));
        assert!(harmony_home.contains("远端服务器管理（高级）"));
        assert!(!harmony_home.contains("本地 Linux 环境"));
        assert!(!harmony_home.contains("外部目录挂载"));
        assert!(!harmony_home.contains("无感 OTA 与回滚"));
        assert!(!harmony_home.contains("本机与远端节点"));
        assert!(!harmony_home.contains("App 客户端版本检查"));

        // Harmony subpage requests for unsupported OTA or local tabs safely fall back to nodes.
        store.drawer.settings_layer = SettingsLayer::RemoteServerAndProviders;
        for blocked in ["ota", "sandbox", "storage", "vscreen", "mobile", "background"] {
            store.drawer.settings_server_tab = blocked.to_string();
            let sub_html = render_dual_layer_settings_chip(&store).unwrap();
            assert!(
                sub_html.contains("远端节点连接"),
                "harmony tab `{blocked}` should fall back to nodes"
            );
            assert!(
                !sub_html.contains("确认更新重启"),
                "harmony tab `{blocked}` must not render OTA controls"
            );
        }

        // Harmony provider pool notice omits offline/local framing.
        store.drawer.settings_server_tab = "providers".to_string();
        let prov_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(prov_html.contains("配置保存至当前所连远端节点"));
        assert!(!prov_html.contains("本机离线"));

        // Android OTA subpage exposes explicit App client upgrade check.
        store.bootstrap = ClientBootstrap {
            protocol_version: 1,
            platform: ClientPlatform::Android,
            mode: "local-host-and-ui".to_string(),
            capabilities: ClientCapabilities {
                remote_ui_only: false,
                can_host_local_daemon: true,
                supports_endpoint_switcher: true,
                supports_storage_bridge: true,
                ..ClientCapabilities::default()
            },
            active_endpoint: "http://127.0.0.1:10086".to_string(),
            endpoints: Vec::new(),
            app_version_name: Some("0.5.1".to_string()),
        };
        store.drawer.settings_server_tab = "ota".to_string();
        let android_ota = render_dual_layer_settings_chip(&store).unwrap();
        assert!(android_ota.contains("App 客户端升级检查"));
        assert!(android_ota.contains(r#"data-ui-act="client-check-update""#));
        assert!(android_ota.contains("0.5.1"));
        assert!(android_ota.contains("检查升级"));
    }

    #[test]
    fn plugins_sub_tab_defaults_auto_evolve_paused_and_renders_approval_controls() {
        let mut store = UiV2AppStore::new(1280);
        store.drawer.settings_layer = SettingsLayer::RemoteServerAndProviders;
        store.drawer.settings_server_tab = "plugins".to_string();
        store.dynamic_plugins.push(crate::store::DynamicPluginItem {
            plugin_id: "ha-plugin-qqbot".to_string(),
            kind: "edge_gateway".to_string(),
            risk_tier: "high".to_string(),
            status: "ready_to_promote".to_string(),
            active_version: "0.1.0".to_string(),
            lkg_version: "0.1.0".to_string(),
            staged_versions: vec!["0.2.0".to_string()],
            consecutive_failures: 0,
            sidecar_healthy: Some(true),
            in_flight: 0,
        });
        store.plugin_receipts.push(crate::store::PluginReceiptItem {
            receipt_id: "rcpt-1".to_string(),
            plugin_id: "ha-plugin-qqbot".to_string(),
            version: "0.2.0".to_string(),
            rehearsal_task_id: "task-reh-1".to_string(),
            passed: true,
            crash_count: 0,
            error_count: 0,
            latency_p95_ms: 42,
            summary: "verified".to_string(),
        });
        let html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(html.contains("动态插件与自进化"), "{html}");
        assert!(html.contains("已暂停（仅手动演练与审批）"), "{html}");
        assert!(html.contains(r#"data-bop="plugin:global:set_auto_evolve""#), "{html}");
        assert!(html.contains("批准热切"), "{html}");
        assert!(html.contains(r#"data-bop="plugin:ha-plugin-qqbot:promote""#), "{html}");
        assert!(html.contains(r#"data-bop-arg1="0.2.0""#), "{html}");
        assert!(html.contains("回滚 LKG"), "{html}");
        assert!(html.contains("task-reh-1"), "{html}");
    }

    #[test]
    fn plugins_sub_tab_renders_all_four_upgrade_and_cordis_sections() {
        let mut store = UiV2AppStore::new(1280);
        store.drawer.settings_layer = SettingsLayer::RemoteServerAndProviders;
        store.drawer.settings_server_tab = "plugins".to_string();
        store.self_source_repo_path = Some("/Volumes/extension/code/humanagent".to_string());
        store
            .projects
            .iter_mut()
            .for_each(|p| p.is_self_source = p.id == "humanagent");
        store.upgrade_inbox.push(crate::store::UpgradeInboxItemVm {
            request_id: "upg-low-1".to_string(),
            dedup_key: "ha-ui::button-fix".to_string(),
            target_plugin: "ha-ui".to_string(),
            category: "low_risk_plugin".to_string(),
            summary: "Fix settings button spacing".to_string(),
            desired_capability: "Cleaner mobile layout".to_string(),
            evidence_refs: vec!["task:t-123".to_string()],
            reporters: vec!["humanagent:explicit".to_string()],
            report_count: 2,
            triage_summary: Some("Low-risk CSS tweak".to_string()),
            status: "pendingApproval".to_string(),
            auto_promote_low_risk: false,
            ..crate::store::UpgradeInboxItemVm::default()
        });
        store.cordis_graph = Some(crate::store::CordisGraphVm {
            fibers: vec![crate::store::CordisFiberVm {
                fiber_id: "fib-ui-1".to_string(),
                plugin_id: "ha-ui".to_string(),
                version: "1.0.0".to_string(),
                scope: "global".to_string(),
                status: "active".to_string(),
                provides: vec!["ui.v2@1".to_string()],
                injects: vec!["kernel.http@1".to_string()],
            }],
            services: vec![crate::store::CordisServiceSpecVm {
                name: "ui.v2".to_string(),
                contract_version: "1".to_string(),
                provider_fiber_id: "fib-ui-1".to_string(),
                scope: "global".to_string(),
            }],
            scopes: vec!["global".to_string(), "rehearsal:ha-ui:1.0.1".to_string()],
            lkg_retention: 3,
        });
        let html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(html.contains("A. 源码项目与专属升级官绑定"), "{html}");
        assert!(html.contains(r#"data-bop-form="runtime-set-self-source-repo""#), "{html}");
        assert!(html.contains("/Volumes/extension/code/humanagent"), "{html}");
        assert!(html.contains("humanagent:tech_master"), "{html}");
        assert!(html.contains("B. 升级审批收件箱（Gate 1 准入审批）"), "{html}");
        assert!(html.contains("批准动工"), "{html}");
        assert!(html.contains(r#"data-bop="upgrade:upg-low-1:approve""#), "{html}");
        assert!(html.contains("拒绝"), "{html}");
        assert!(html.contains(r#"data-bop="upgrade:upg-low-1:reject""#), "{html}");
        assert!(html.contains("低风险插件排练通过后自动热切"), "{html}");
        assert!(html.contains(r#"data-bop="upgrade_ui:upg-low-1:toggle_auto_promote""#), "{html}");
        assert!(html.contains("C. 待上线热切审批（Gate 2）与动态插件列表"), "{html}");
        assert!(html.contains("D. Cordis 插件依赖图与 Fiber 状态"), "{html}");
        assert!(html.contains("fib-ui-1"), "{html}");
        assert!(html.contains("ui.v2@1"), "{html}");
        assert!(html.contains("rehearsal:ha-ui:1.0.1"), "{html}");
        assert!(html.contains("LKG 保留 3 版本"), "{html}");

        // Toggle autoPromoteLowRisk via store action and verify button arg flips to true
        crate::live_sync::on_generic_backend_op(
            &mut store,
            "upgrade_ui",
            "upg-low-1",
            "toggle_auto_promote",
            "",
            "",
            "",
        );
        let toggled_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(toggled_html.contains(r#"aria-checked="true""#), "{toggled_html}");
        assert!(toggled_html.contains(r#"data-bop-arg1="true""#), "{toggled_html}");
    }

    #[test]
    fn plugins_sub_tab_renders_bedrock_health_and_tunables_with_html_escaping() {
        let mut store = UiV2AppStore::new(1280);
        store.drawer.settings_layer = SettingsLayer::RemoteServerAndProviders;
        store.drawer.settings_server_tab = "plugins".to_string();
        store.bedrock_health = Some(crate::store::BedrockHealthVm {
            kv_cache_prefix_hit_rate_pct: 94.2,
            compaction_trigger_count: 7,
            turn_stall_or_timeout_count: 1,
            boot_recovery_quarantine_count: 2,
            lease_epoch_conflict_count: 0,
            observing_plugins_count: 3,
            sealed_bedrock_version: Some("v0.9.9-<script>alert(1)</script>".to_string()),
            healthy: false,
            anomalies: vec!["<img src=x onerror=alert(2)> high stall".to_string()],
            captured_at_ms: 1735200000000,
        });
        store.bedrock_tunables_json =
            r#"{"context":{"recentQuoteMaxChars":12000,"note":"</textarea><script>bad()</script>"}}"#
                .to_string();

        let html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(html.contains("E. 基座长期被动监测（Bedrock Health）"), "{html}");
        assert!(html.contains("存在异常"), "{html}");
        assert!(html.contains("94.2%"), "{html}");
        assert!(html.contains("7 次"), "{html}");
        assert!(html.contains("1 次"), "{html}");
        assert!(html.contains("2 项"), "{html}");
        assert!(html.contains("0 次"), "{html}");
        assert!(html.contains("3 个"), "{html}");
        assert!(html.contains("1735200000000"), "{html}");
        assert!(
            html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
            "sealed bedrock version must be escaped: {html}"
        );
        assert!(
            html.contains("&lt;img src=x onerror=alert(2)&gt;"),
            "anomalies must be escaped: {html}"
        );
        assert!(!html.contains("<script>alert(1)</script>"), "{html}");
        assert!(!html.contains("<img src=x onerror=alert(2)>"), "{html}");

        assert!(
            html.contains("F. 基座可配置参数（BedrockTunables · 免重启热加载）"),
            "{html}"
        );
        assert!(html.contains(r#"id="input-bedrock-tunables""#), "{html}");
        assert!(
            html.contains(r#"data-bop-form="runtime-set-bedrock-tunables""#),
            "{html}"
        );
        assert!(html.contains("热更新基座参数"), "{html}");
        assert!(
            html.contains(r#"data-bop="runtime:global:reload_settings""#),
            "{html}"
        );
        assert!(html.contains("从磁盘热重载"), "{html}");
        assert!(
            html.contains("&lt;/textarea&gt;&lt;script&gt;bad()&lt;/script&gt;"),
            "tunables JSON inside textarea must be escaped: {html}"
        );
        assert!(!html.contains("</textarea><script>bad()</script>"), "{html}");
    }

    #[test]
    fn plugins_sub_tab_hydrates_bedrock_health_and_tunables_and_dispatches_ops() {
        let mut store = UiV2AppStore::new(1280);
        store.live_sync_enabled = true;

        crate::live_sync::ingest_http_response(
            &mut store,
            "bedrock_health",
            200,
            "application/json",
            r#"{"ok":true,"kvCachePrefixHitRatePct":98.5,"compactionTriggerCount":4,"turnStallOrTimeoutCount":0,"bootRecoveryQuarantineCount":0,"leaseEpochConflictCount":0,"observingPluginsCount":1,"sealedBedrockVersion":"bedrock-20261226","healthy":true,"anomalies":[],"capturedAtMs":1735200100000}"#,
        );
        let h = store.bedrock_health.as_ref().expect("bedrock_health hydrated");
        assert!(h.healthy);
        assert_eq!(h.sealed_bedrock_version.as_deref(), Some("bedrock-20261226"));
        assert_eq!(h.compaction_trigger_count, 4);
        assert_eq!(h.observing_plugins_count, 1);

        // Nested { ok, tunables: { ... } }
        crate::live_sync::ingest_http_response(
            &mut store,
            "bedrock_tunables",
            200,
            "application/json",
            r#"{"ok":true,"tunables":{"context":{"recentQuoteMaxChars":14000}}}"#,
        );
        assert!(store.bedrock_tunables_json.contains("14000"));

        // Raw flattened object fallback
        crate::live_sync::ingest_http_response(
            &mut store,
            "bedrock_tunables",
            200,
            "application/json",
            r#"{"context":{"recentQuoteMaxChars":16000},"turnLoop":{}}"#,
        );
        assert!(store.bedrock_tunables_json.contains("16000"));

        // Invalid JSON rejected without enqueueing HTTP op
        store.pending_http_effects.clear();
        crate::live_sync::on_generic_backend_op(
            &mut store,
            "runtime",
            "global",
            "set_bedrock_tunables",
            "{not-json",
            "",
            "",
        );
        assert!(store.pending_http_effects.is_empty());

        // Valid JSON dispatches runtime.set_bedrock_tunables
        crate::live_sync::on_generic_backend_op(
            &mut store,
            "runtime",
            "global",
            "set_bedrock_tunables",
            r#"{"context":{"recentQuoteMaxChars":15000}}"#,
            "",
            "",
        );
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.tag == "op:runtime.set_bedrock_tunables"
                && e.request
                    .body_json
                    .as_deref()
                    .unwrap_or("")
                    .contains(r#""tunables":{"context":{"recentQuoteMaxChars":15000}}"#)));

        // Reload settings dispatches runtime.reload_settings
        store.pending_http_effects.clear();
        crate::live_sync::on_generic_backend_op(
            &mut store,
            "runtime",
            "global",
            "reload_settings",
            "",
            "",
            "",
        );
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.tag == "op:runtime.reload_settings"));
    }
}
