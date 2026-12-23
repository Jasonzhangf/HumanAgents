use ha_config::{
    canonical_provider_id, ProjectProviderOverrideConfig, ProviderPoolEntry, SubagentDefaultConfig,
};
use ha_types::{ConsoleAgentRole, DispatchPurposeKind, SubagentRole, TaskSnapshot};
use std::collections::{BTreeMap, HashSet};
use pipeline_runtime::operators::parse_gate;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderDefaultsScope {
    ProjectOverride,
    CeoRoleOverride,
    GlobalDefaults,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderDefaultsScopeRule {
    pub has_non_global_project_id: bool,
    pub is_ceo_scope: bool,
    pub scope: ProviderDefaultsScope,
}

// @table:decisions object=ProviderDefaultsScope module=provider_routing
pub const PROVIDER_DEFAULTS_SCOPE_TABLE: &[ProviderDefaultsScopeRule] = &[
    ProviderDefaultsScopeRule {
        has_non_global_project_id: true,
        is_ceo_scope: false,
        scope: ProviderDefaultsScope::ProjectOverride,
    },
    ProviderDefaultsScopeRule {
        has_non_global_project_id: true,
        is_ceo_scope: true,
        scope: ProviderDefaultsScope::ProjectOverride,
    },
    ProviderDefaultsScopeRule {
        has_non_global_project_id: false,
        is_ceo_scope: true,
        scope: ProviderDefaultsScope::CeoRoleOverride,
    },
    ProviderDefaultsScopeRule {
        has_non_global_project_id: false,
        is_ceo_scope: false,
        scope: ProviderDefaultsScope::GlobalDefaults,
    },
];

pub fn resolve_provider_defaults_scope(
    has_non_global_project_id: bool,
    is_ceo_scope: bool,
) -> Result<ProviderDefaultsScope, &'static str> {
    appsdk_table_engine::find_rule(PROVIDER_DEFAULTS_SCOPE_TABLE, |r| {
        r.has_non_global_project_id == has_non_global_project_id
            && r.is_ceo_scope == is_ceo_scope
    })?
    .map(|r| r.scope)
    .ok_or("TABLE_NO_MATCH")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CeoOverrideOutcome {
    ClearBoth,
    ModelOnly,
    ExplicitBoth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CeoOverrideRule {
    has_input: bool,
    effective_same_as_global_prov: bool,
    has_non_default_model: bool,
    outcome: CeoOverrideOutcome,
}

// @table:decisions object=CeoSessionOverride module=provider_routing
const CEO_SESSION_OVERRIDE_TABLE: &[CeoOverrideRule] = &[
    CeoOverrideRule {
        has_input: false,
        effective_same_as_global_prov: true,
        has_non_default_model: false,
        outcome: CeoOverrideOutcome::ClearBoth,
    },
    CeoOverrideRule {
        has_input: true,
        effective_same_as_global_prov: true,
        has_non_default_model: true,
        outcome: CeoOverrideOutcome::ModelOnly,
    },
    CeoOverrideRule {
        has_input: true,
        effective_same_as_global_prov: true,
        has_non_default_model: false,
        outcome: CeoOverrideOutcome::ClearBoth,
    },
    CeoOverrideRule {
        has_input: true,
        effective_same_as_global_prov: false,
        has_non_default_model: true,
        outcome: CeoOverrideOutcome::ExplicitBoth,
    },
    CeoOverrideRule {
        has_input: true,
        effective_same_as_global_prov: false,
        has_non_default_model: false,
        outcome: CeoOverrideOutcome::ExplicitBoth,
    },
];

/// Pure operator constructing the updated `subagents.ceo` role config when switching
/// Provider or Model inside the CEO (`global:ceo`) session composer.
/// Preserves CEO effort and explicit failover settings while never mutating global defaults.
pub fn build_ceo_session_override_config(
    existing: Option<&SubagentDefaultConfig>,
    global_default_provider: Option<&str>,
    global_default_model: Option<&str>,
    chosen_provider: Option<&str>,
    chosen_model: Option<&str>,
) -> SubagentDefaultConfig {
    let norm = |s: Option<&str>| {
        s.map(str::trim)
            .filter(|v| !v.is_empty())
            .map(ToString::to_string)
    };
    let mut cfg = existing.cloned().unwrap_or_default();
    let prov = norm(chosen_provider);
    let model = norm(chosen_model);
    let g_prov = norm(global_default_provider);
    let g_model = norm(global_default_model);

    let has_input = prov.is_some() || model.is_some();
    let effective_same_as_global_prov = match (prov.as_deref(), g_prov.as_deref()) {
        (None, _) => true,
        (Some(p), Some(gp)) => canonical_provider_id(p) == canonical_provider_id(gp),
        (Some(_), None) => false,
    };
    let has_non_default_model = model.is_some() && model != g_model;
    let outcome = appsdk_table_engine::find_rule(CEO_SESSION_OVERRIDE_TABLE, |r| {
        r.has_input == has_input
            && (!has_input
                || (r.effective_same_as_global_prov == effective_same_as_global_prov
                    && r.has_non_default_model == has_non_default_model))
    })
    .expect("unique CEO override rule")
    .expect("CEO_SESSION_OVERRIDE_TABLE is exhaustive")
    .outcome;

    match outcome {
        CeoOverrideOutcome::ClearBoth => {
            cfg.provider = None;
            cfg.model = None;
        }
        CeoOverrideOutcome::ModelOnly => {
            cfg.provider = None;
            cfg.model = model;
        }
        CeoOverrideOutcome::ExplicitBoth => {
            cfg.provider = prov;
            cfg.model = model;
        }
    }
    cfg
}

#[derive(Debug, Clone, Copy)]
pub struct DispatchPurposeRouteRow {
    pub purpose_kind: DispatchPurposeKind,
    pub role_routing_key: Option<&'static str>,
}

// @table:decisions object=ProviderRouting module=provider_routing
pub const DISPATCH_PURPOSE_ROUTING_TABLE: &[DispatchPurposeRouteRow] = &[
    DispatchPurposeRouteRow {
        purpose_kind: DispatchPurposeKind::ApprovalReview,
        role_routing_key: Some("task_review"),
    },
    DispatchPurposeRouteRow {
        purpose_kind: DispatchPurposeKind::MemoryReview,
        role_routing_key: Some("memory_review"),
    },
    DispatchPurposeRouteRow {
        purpose_kind: DispatchPurposeKind::MemoryReconcile,
        role_routing_key: Some("memory_review"),
    },
    DispatchPurposeRouteRow {
        purpose_kind: DispatchPurposeKind::MemoryAudit,
        role_routing_key: Some("memory"),
    },
    DispatchPurposeRouteRow {
        purpose_kind: DispatchPurposeKind::ProviderMonitor,
        role_routing_key: None,
    },
    DispatchPurposeRouteRow {
        purpose_kind: DispatchPurposeKind::WakeupRelay,
        role_routing_key: None,
    },
    DispatchPurposeRouteRow {
        purpose_kind: DispatchPurposeKind::DeadUpstreamAudit,
        role_routing_key: Some("auditor"),
    },
    DispatchPurposeRouteRow {
        purpose_kind: DispatchPurposeKind::DeadUpstreamCleanup,
        role_routing_key: None,
    },
    DispatchPurposeRouteRow {
        purpose_kind: DispatchPurposeKind::TechMasterRetrospective,
        role_routing_key: Some("tech_master"),
    },
];

#[derive(Debug, Clone, Copy)]
pub struct SubagentRoleRoutingKeyRule {
    pub subagent_role: SubagentRole,
    pub role_key: &'static str,
}

// @table:decisions object=SubagentRoleRoutingKey module=provider_routing
pub const SUBAGENT_ROLE_ROUTING_KEY_TABLE: &[SubagentRoleRoutingKeyRule] = &[
    SubagentRoleRoutingKeyRule { subagent_role: SubagentRole::Reviewer, role_key: "task_review" },
    SubagentRoleRoutingKeyRule { subagent_role: SubagentRole::Worker, role_key: "worker" },
    SubagentRoleRoutingKeyRule { subagent_role: SubagentRole::Auditor, role_key: "auditor" },
    SubagentRoleRoutingKeyRule { subagent_role: SubagentRole::TechMaster, role_key: "tech_master" },
];

#[derive(Debug, Clone, Copy)]
pub struct LegacyRoleDefaultAliasRule {
    pub role_key: &'static str,
    pub legacy_key: &'static str,
}

// @table:decisions object=RoleDefaultLegacyAlias module=provider_routing
pub const LEGACY_ROLE_DEFAULT_ALIAS_TABLE: &[LegacyRoleDefaultAliasRule] = &[
    LegacyRoleDefaultAliasRule { role_key: "task_review", legacy_key: "reviewer" },
    LegacyRoleDefaultAliasRule { role_key: "memory_review", legacy_key: "reviewer" },
];

#[derive(Debug, Clone, Copy)]
pub struct ThinkingEffortAliasRule {
    pub alias: &'static str,
    pub canonical: &'static str,
}

// @table:decisions object=ThinkingEffortAlias module=provider_routing
pub const THINKING_EFFORT_ALIAS_TABLE: &[ThinkingEffortAliasRule] = &[
    ThinkingEffortAliasRule { alias: "off", canonical: "off" },
    ThinkingEffortAliasRule { alias: "none", canonical: "off" },
    ThinkingEffortAliasRule { alias: "low", canonical: "low" },
    ThinkingEffortAliasRule { alias: "medium", canonical: "medium" },
    ThinkingEffortAliasRule { alias: "med", canonical: "medium" },
    ThinkingEffortAliasRule { alias: "high", canonical: "high" },
    ThinkingEffortAliasRule { alias: "xhigh", canonical: "xhigh" },
    ThinkingEffortAliasRule { alias: "extra_high", canonical: "xhigh" },
    ThinkingEffortAliasRule { alias: "extra-high", canonical: "xhigh" },
    ThinkingEffortAliasRule { alias: "max", canonical: "max" },
];

#[derive(Debug, Clone, Copy)]
pub struct RoleDefaultThinkingEffortRule {
    pub role_key: &'static str,
    pub effort: &'static str,
}

// @table:decisions object=RoleDefaultThinkingEffort module=provider_routing
pub const ROLE_DEFAULT_THINKING_EFFORT_TABLE: &[RoleDefaultThinkingEffortRule] = &[
    RoleDefaultThinkingEffortRule { role_key: "reviewer", effort: "medium" },
    RoleDefaultThinkingEffortRule { role_key: "task_review", effort: "medium" },
    RoleDefaultThinkingEffortRule { role_key: "memory_review", effort: "medium" },
    RoleDefaultThinkingEffortRule { role_key: "auditor", effort: "medium" },
    RoleDefaultThinkingEffortRule { role_key: "worker", effort: "high" },
    RoleDefaultThinkingEffortRule { role_key: "tech_master", effort: "high" },
];

/// Maps a task snapshot to its canonical role routing key (`task_review`,
/// `memory_review`, `worker`, `auditor`, `ceo`, `explicit`, `implicit`, `memory`, or `patrol`).
pub fn role_routing_key_for_task(snap: &TaskSnapshot) -> &'static str {
    role_routing_key_for_task_with_subagent(snap, true)
}

/// Shared role-routing key mapper with optional `subagent_role` precedence (`false` preserves
/// fallback routing lookup over `dispatch_purpose` + `ConsoleAgentRole` without duplicating tables).
pub fn role_routing_key_for_task_with_subagent(
    snap: &TaskSnapshot,
    include_subagent: bool,
) -> &'static str {
    if let Some(dp) = snap.dispatch_purpose.as_ref() {
        if let Some(rk) = appsdk_table_engine::find_rule(DISPATCH_PURPOSE_ROUTING_TABLE, |r| r.purpose_kind == dp.kind).expect("unique table rule")
            .and_then(|r| r.role_routing_key)
        {
            return rk;
        }
    }
    if include_subagent {
        if let Some(sub) = snap.subagent_role {
            return appsdk_table_engine::find_rule(SUBAGENT_ROLE_ROUTING_KEY_TABLE, |r| {
                r.subagent_role == sub
            })
            .expect("SUBAGENT_ROLE_ROUTING_KEY_TABLE must be conflict free")
            .expect("SUBAGENT_ROLE_ROUTING_KEY_TABLE must cover every SubagentRole")
            .role_key;
        }
    }
    let owner = crate::fsm::effective_execution_holder(snap);
    let owner_role = ConsoleAgentRole::from_agent_key(owner);
    appsdk_table_engine::find_rule(
        crate::subjects::s10_provider_routing::policy::INTAKE_AGENT_ROLE_ROUTING_TABLE,
        |r| r.agent_role == owner_role,
    )
    .expect("INTAKE_AGENT_ROLE_ROUTING_TABLE must be conflict free")
    .expect("INTAKE_AGENT_ROLE_ROUTING_TABLE must cover every ConsoleAgentRole")
    .role_key
}

/// Resolves the effective `SubagentDefaultConfig` for `role_key`, preserving backward
/// compatibility with legacy `[subagents.reviewer]` when `task_review` or `memory_review`
/// is not explicitly configured.
pub fn resolve_role_default_config<'a>(
    role_key: &str,
    subagent_defaults: &'a BTreeMap<String, SubagentDefaultConfig>,
) -> Option<&'a SubagentDefaultConfig> {
    let legacy_key = appsdk_table_engine::find_rule(LEGACY_ROLE_DEFAULT_ALIAS_TABLE, |r| {
        r.role_key == role_key
    })
    .expect("LEGACY_ROLE_DEFAULT_ALIAS_TABLE must be conflict free")
    .map(|r| r.legacy_key);
    subagent_defaults
        .get(role_key)
        .or_else(|| legacy_key.and_then(|key| subagent_defaults.get(key)))
}

/// Effective routing snapshot after applying 4-tier cascading overrides
/// (Project Role > Project Default > Global Role > Global Default).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EffectiveProjectProviderRouting {
    pub default_provider: Option<String>,
    pub default_model: Option<String>,
    pub default_fallback_provider: Option<String>,
    pub default_fallback_model: Option<String>,
    pub default_failover_strategy: Option<String>,
    pub subagent_defaults: BTreeMap<String, SubagentDefaultConfig>,
}

/// Pure operator merging global provider defaults and role routing with an optional per-project override.
/// Unconfigured fields and roles inherit seamlessly; fallback overrides follow strict 4-tier replacement:
/// Project Role > Project Default > Global Role > Global Default.
pub fn merge_project_provider_routing(
    global_default_provider: Option<&str>,
    global_default_model: Option<&str>,
    global_default_fallback_provider: Option<&str>,
    global_default_fallback_model: Option<&str>,
    global_subagent_defaults: &BTreeMap<String, SubagentDefaultConfig>,
    project_override: Option<&ProjectProviderOverrideConfig>,
) -> EffectiveProjectProviderRouting {
    let norm = |s: Option<&str>| {
        s.map(str::trim)
            .filter(|v| !v.is_empty())
            .map(ToString::to_string)
    };
    let g_fb_prov = norm(global_default_fallback_provider);
    let g_fb_model = norm(global_default_fallback_model);
    let Some(ov) = project_override.filter(|o| !o.is_empty()) else {
        return EffectiveProjectProviderRouting {
            default_provider: norm(global_default_provider),
            default_model: norm(global_default_model),
            default_fallback_provider: g_fb_prov,
            default_fallback_model: g_fb_model,
            default_failover_strategy: None,
            subagent_defaults: global_subagent_defaults.clone(),
        };
    };

    let proj_def_prov = norm(ov.default_provider.as_deref());
    let proj_def_model = norm(ov.default_model.as_deref());
    let proj_def_fb_prov = norm(ov.default_fallback_provider.as_deref());
    let proj_def_fb_model = norm(ov.default_fallback_model.as_deref());
    let proj_def_fb_strat = norm(ov.default_failover_strategy.as_deref());
    let proj_def_fb_disabled = proj_def_fb_strat
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("disabled") || s.eq_ignore_ascii_case("none"));
    let proj_def_fb_override = proj_def_fb_disabled || proj_def_fb_prov.is_some();

    let mut eff_roles = global_subagent_defaults.clone();

    // Primary provider/model override (does NOT wipe inherited fallback rules).
    let (eff_default_provider, eff_default_model) = if let Some(ref pid) = proj_def_prov {
        for cfg in eff_roles.values_mut() {
            cfg.provider = Some(pid.clone());
            cfg.model = proj_def_model.clone();
        }
        (Some(pid.clone()), proj_def_model.clone())
    } else {
        let g_prov_canon = norm(global_default_provider).map(|p| canonical_provider_id(&p).to_string());
        if let Some(ref model_override) = proj_def_model {
            for cfg in eff_roles.values_mut() {
                let role_prov_canon =
                    norm(cfg.provider.as_deref()).map(|p| canonical_provider_id(&p).to_string());
                let inherits_global_prov = match (&role_prov_canon, &g_prov_canon) {
                    (None, _) => true,
                    (Some(rp), Some(gp)) => rp == gp,
                    _ => false,
                };
                if inherits_global_prov {
                    cfg.model = Some(model_override.clone());
                }
            }
        }
        (
            norm(global_default_provider),
            proj_def_model.or_else(|| norm(global_default_model)),
        )
    };

    // Project default fallback override: replaces inherited global role fallbacks so
    // Project Default strictly beats Global Role (and Global Default).
    let (eff_def_fb_prov, eff_def_fb_model, eff_def_fb_strat) = if proj_def_fb_disabled {
        for cfg in eff_roles.values_mut() {
            cfg.fallback_provider = None;
            cfg.fallback_model = None;
            cfg.fallback_providers.clear();
            cfg.failover_strategy = Some("disabled".to_string());
        }
        (None, None, Some("disabled".to_string()))
    } else if let Some(ref pfb) = proj_def_fb_prov {
        for cfg in eff_roles.values_mut() {
            cfg.fallback_provider = Some(pfb.clone());
            cfg.fallback_model = proj_def_fb_model.clone();
            cfg.fallback_providers.clear();
            cfg.failover_strategy = Some("on_failure".to_string());
        }
        (
            Some(pfb.clone()),
            proj_def_fb_model.clone(),
            Some("on_failure".to_string()),
        )
    } else {
        (g_fb_prov, g_fb_model, None)
    };

    // Project role overrides: strictly override Project Default, Global Role, and Global Default.
    for (role, p_cfg) in &ov.subagent_defaults {
        if p_cfg.is_empty() {
            continue;
        }
        let mut merged = eff_roles.get(role).cloned().unwrap_or_default();
        if let Some(p_prov) = norm(p_cfg.provider.as_deref()) {
            merged.provider = Some(p_prov);
            merged.model = norm(p_cfg.model.as_deref());
        } else if let Some(p_model) = norm(p_cfg.model.as_deref()) {
            merged.model = Some(p_model);
        }
        if let Some(p_effort) = norm(p_cfg.effort.as_deref()) {
            merged.effort = Some(p_effort);
        }
        let explicit_strategy = norm(p_cfg.failover_strategy.as_deref());
        let has_explicit_fb_list = !p_cfg.fallback_providers.is_empty();
        let has_explicit_fb_single = norm(p_cfg.fallback_provider.as_deref()).is_some();
        if has_explicit_fb_single || has_explicit_fb_list {
            merged.fallback_provider = norm(p_cfg.fallback_provider.as_deref());
            merged.fallback_model = if has_explicit_fb_single {
                norm(p_cfg.fallback_model.as_deref())
            } else {
                None
            };
            merged.fallback_providers = p_cfg
                .fallback_providers
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect();
            merged.failover_strategy =
                explicit_strategy.or_else(|| Some("on_failure".to_string()));
        } else if let Some(strat) = explicit_strategy {
            let disable_fb = strat.eq_ignore_ascii_case("disabled")
                || strat.eq_ignore_ascii_case("none");
            merged.failover_strategy = Some(strat);
            if disable_fb {
                merged.fallback_provider = None;
                merged.fallback_model = None;
                merged.fallback_providers.clear();
            }
        } else if proj_def_fb_override {
            // Already applied above via project default fallback override.
        }
        eff_roles.insert(role.clone(), merged);
    }

    EffectiveProjectProviderRouting {
        default_provider: eff_default_provider,
        default_model: eff_default_model,
        default_fallback_provider: eff_def_fb_prov,
        default_fallback_model: eff_def_fb_model,
        default_failover_strategy: eff_def_fb_strat,
        subagent_defaults: eff_roles,
    }
}

/// Strips any project-level or role-level field that matches the effective global default so
/// `<data_root>/config.toml` only stores genuine per-project overrides (sparse diff).
pub fn prune_redundant_project_provider_override(
    global_default_provider: Option<&str>,
    global_default_model: Option<&str>,
    global_default_fallback_provider: Option<&str>,
    global_default_fallback_model: Option<&str>,
    global_subagent_defaults: &BTreeMap<String, SubagentDefaultConfig>,
    candidate: ProjectProviderOverrideConfig,
) -> ProjectProviderOverrideConfig {
    let norm = |s: Option<&str>| {
        s.map(str::trim)
            .filter(|v| !v.is_empty())
            .map(ToString::to_string)
    };
    let same_prov = |a: Option<&str>, b: Option<&str>| match (
        parse_gate::first_non_empty(&[a.as_deref()]),
        parse_gate::first_non_empty(&[b.as_deref()]),
    ) {
        (Some(x), Some(y)) => canonical_provider_id(x) == canonical_provider_id(y),
        (None, None) => true,
        _ => false,
    };

    let g_def_prov = norm(global_default_provider);
    let g_def_model = norm(global_default_model);
    let g_fb_prov = norm(global_default_fallback_provider);
    let g_fb_model = norm(global_default_fallback_model);
    let cand_def_prov = norm(candidate.default_provider.as_deref());
    let cand_def_model = norm(candidate.default_model.as_deref());
    let cand_fb_prov = norm(candidate.default_fallback_provider.as_deref());
    let cand_fb_model = norm(candidate.default_fallback_model.as_deref());
    let cand_fb_strat = norm(candidate.default_failover_strategy.as_deref());

    let pruned_def_prov = match cand_def_prov {
        Some(ref p) if same_prov(Some(p.as_str()), g_def_prov.as_deref()) => None,
        other => other,
    };
    let pruned_def_model = if pruned_def_prov.is_none() && cand_def_model == g_def_model {
        None
    } else {
        cand_def_model
    };

    let cand_fb_disabled = cand_fb_strat
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("disabled") || s.eq_ignore_ascii_case("none"));
    let (pruned_fb_prov, pruned_fb_model, pruned_fb_strat) = if cand_fb_disabled {
        (None, None, Some("disabled".to_string()))
    } else if same_prov(cand_fb_prov.as_deref(), g_fb_prov.as_deref()) {
        if cand_fb_prov.is_some() && cand_fb_model != g_fb_model {
            (cand_fb_prov, cand_fb_model, Some("on_failure".to_string()))
        } else {
            (None, None, None)
        }
    } else {
        let strat = if cand_fb_prov.is_some() {
            cand_fb_strat.or_else(|| Some("on_failure".to_string()))
        } else {
            None
        };
        (cand_fb_prov, cand_fb_model, strat)
    };

    let default_only = ProjectProviderOverrideConfig {
        default_provider: pruned_def_prov.clone(),
        default_model: pruned_def_model.clone(),
        default_fallback_provider: pruned_fb_prov.clone(),
        default_fallback_model: pruned_fb_model.clone(),
        default_failover_strategy: pruned_fb_strat.clone(),
        subagent_defaults: BTreeMap::new(),
    };
    let baseline = merge_project_provider_routing(
        g_def_prov.as_deref(),
        g_def_model.as_deref(),
        g_fb_prov.as_deref(),
        g_fb_model.as_deref(),
        global_subagent_defaults,
        Some(&default_only),
    );
    let eff_def_prov = baseline.default_provider;
    let eff_def_model = baseline.default_model;
    let baseline_roles = baseline.subagent_defaults;

    let mut pruned_roles = BTreeMap::new();
    for (role, mut cfg) in candidate.subagent_defaults {
        let base = baseline_roles.get(&role);
        let base_prov = base
            .and_then(|b| norm(b.provider.as_deref()))
            .or_else(|| eff_def_prov.clone());
        let base_model = base
            .and_then(|b| norm(b.model.as_deref()))
            .or_else(|| eff_def_model.clone());
        let base_effort = base.and_then(|b| norm(b.effort.as_deref()));
        let base_fb_prov = base.and_then(|b| norm(b.fallback_provider.as_deref()));
        let base_fb_model = base.and_then(|b| norm(b.fallback_model.as_deref()));
        let base_fb_strat = base.and_then(|b| norm(b.failover_strategy.as_deref()));
        let base_fb_list: Vec<String> = base
            .map(|b| {
                b.fallback_providers
                    .iter()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();

        cfg.provider = norm(cfg.provider.as_deref());
        cfg.model = norm(cfg.model.as_deref());
        cfg.effort = norm(cfg.effort.as_deref());
        cfg.fallback_provider = norm(cfg.fallback_provider.as_deref());
        cfg.fallback_model = norm(cfg.fallback_model.as_deref());
        cfg.failover_strategy = norm(cfg.failover_strategy.as_deref());
        cfg.fallback_providers = cfg
            .fallback_providers
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        if same_prov(cfg.provider.as_deref(), base_prov.as_deref()) {
            cfg.provider = None;
        }
        if cfg.provider.is_none() && cfg.model == base_model {
            cfg.model = None;
        }
        if cfg.effort == base_effort {
            cfg.effort = None;
        }
        if same_prov(cfg.fallback_provider.as_deref(), base_fb_prov.as_deref()) {
            if cfg.fallback_model == base_fb_model {
                cfg.fallback_provider = None;
                cfg.fallback_model = None;
            }
            if cfg.failover_strategy == base_fb_strat
                || (base_fb_prov.is_none() && cfg.failover_strategy.as_deref() == Some("on_failure"))
            {
                cfg.failover_strategy = None;
            }
        }
        if cfg.fallback_providers == base_fb_list {
            cfg.fallback_providers.clear();
        }
        if !cfg.is_empty() {
            pruned_roles.insert(role, cfg);
        }
    }

    ProjectProviderOverrideConfig {
        default_provider: pruned_def_prov,
        default_model: pruned_def_model,
        default_fallback_provider: pruned_fb_prov,
        default_fallback_model: pruned_fb_model,
        default_failover_strategy: pruned_fb_strat,
        subagent_defaults: pruned_roles,
    }
}

/// Resolves the next untried EXPLICITLY CONFIGURED backup `(provider_id, optional_model)` for
/// a task role when the primary provider fails.
/// Strict override semantics:
/// - Role `failover_strategy = "disabled"|"none"` stops failover (`None`).
/// - Role-configured fallback overrides `default_fallback_providers` (never appends beneath it).
/// - When no role-level fallback is configured, `default_fallback_providers` is used.
/// NEVER auto-falls back to unconfigured pool providers.
pub fn resolve_next_fallback_provider_spec(
    role_key: &str,
    tried_providers: &HashSet<String>,
    subagent_defaults: &BTreeMap<String, SubagentDefaultConfig>,
    provider_pool: &BTreeMap<String, ProviderPoolEntry>,
    default_fallback_providers: &[String],
) -> Option<(String, Option<String>)> {
    let role_cfg = resolve_role_default_config(role_key, subagent_defaults);
    let strategy = role_cfg
        .and_then(|c| c.failover_strategy.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("on_failure");
    if strategy.eq_ignore_ascii_case("disabled") || strategy.eq_ignore_ascii_case("none") {
        return None;
    }
    fn parse_row(item: &str) -> (&str, Option<&str>) {
        let trimmed = item.trim();
        let (p, model) = trimmed
            .split_once('/')
            .map_or((trimmed, None), |(p, m)| (p, Some(m)));
        (
            canonical_provider_id(p.trim()),
            model.map(str::trim).filter(|m| !m.is_empty()),
        )
    }
    let role_rows: Vec<_> = match role_cfg {
        Some(rc) => rc
            .fallback_providers
            .iter()
            .map(|item| parse_row(item))
            .chain(rc.fallback_provider.as_deref().map(|p| {
                (
                    canonical_provider_id(p.trim()),
                    rc.fallback_model.as_deref().map(str::trim).filter(|m| !m.is_empty()),
                )
            }))
            .filter(|(id, _)| !id.is_empty())
            .collect(),
        None => Vec::new(),
    };
    let rows: Vec<_> = if !role_rows.is_empty() {
        role_rows
    } else {
        default_fallback_providers
            .iter()
            .map(|item| parse_row(item))
            .filter(|(id, _)| !id.is_empty())
            .collect()
    };
    appsdk_table_engine::decide(&rows, appsdk_table_engine::Mode::Ordered, |(id, _)| {
        !id.is_empty()
            && !tried_providers.iter().any(|t| canonical_provider_id(t) == *id)
            && (provider_pool.is_empty()
                || provider_pool
                    .iter()
                    .any(|(k, e)| canonical_provider_id(k) == *id && e.enabled))
    }, |(id, model)| Ok((id.to_string(), model.map(str::to_owned))))
    .ok()?
    .pop()
}

/// Resolves the effective model for a target `ProviderPoolEntry` without leaking another
/// provider's default or role model across provider boundaries (e.g., failing over from
/// `rcc-responses` / `deepseek-v4.1-flash` to `codex-oauth` / `gpt-6.1-terra`).
pub fn resolve_model_for_provider_entry(
    entry: &ProviderPoolEntry,
    snap_model_override: Option<&str>,
    role_model: Option<&str>,
    role_provider: Option<&str>,
    default_provider_id: Option<&str>,
    default_model_id: Option<&str>,
    snap_provider_override: Option<&str>,
) -> Option<String> {
    fn clean(v: Option<&str>) -> Option<&str> {
        parse_gate::first_non_empty(&[v])
    }

    let entry_id = canonical_provider_id(&entry.id);
    let default_id = clean(default_provider_id).map(canonical_provider_id).unwrap_or("rcc-responses");
    let explicit_role = clean(role_provider).map(canonical_provider_id);
    let switched = clean(snap_provider_override).is_some_and(|id| canonical_provider_id(id) != default_id);
    let role_matches = explicit_role.map_or(!switched && entry_id == default_id, |id| id == entry_id);
    let listed = |model: &str| entry.models.iter().any(|m| m == model);
    enum Source { Task, Role, Default, Provider, Catalog }
    const ORDER: &[Source] = &[Source::Task, Source::Role, Source::Default, Source::Provider, Source::Catalog];
    let value = |source: &Source| match source {
        Source::Task => clean(snap_model_override),
        Source::Role => clean(role_model).filter(|m| listed(m) || (role_matches && entry.models.is_empty())),
        Source::Default => clean(default_model_id).filter(|m| entry_id == default_id && (entry.models.is_empty() || listed(m))),
        Source::Provider => clean(entry.model.as_deref()),
        Source::Catalog => entry.models.first().map(String::as_str),
    };
    ORDER.iter().find_map(value).map(str::to_owned)
}

/// Normalizes a configured thinking effort string into the canonical 1:1 slot set:
/// `"off" | "low" | "medium" | "high" | "xhigh" | "max"`.
pub fn normalize_thinking_effort(raw: Option<&str>) -> Option<&'static str> {
    let s = raw?.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(THINKING_EFFORT_ALIAS_TABLE, |r| r.alias == s)
        .expect("THINKING_EFFORT_ALIAS_TABLE must be conflict free")
        .map(|r| r.canonical)
}

/// Built-in default thinking effort per role when neither role config nor provider config specifies one:
/// - All review/audit roles (`reviewer`, `task_review`, `memory_review`, `auditor`) default to `"medium"`.
/// - Coding (`worker`) defaults to `"high"` (capped at high by default; user can override in config).
pub fn default_thinking_effort_for_role(role_key: &str) -> Option<&'static str> {
    appsdk_table_engine::find_rule(ROLE_DEFAULT_THINKING_EFFORT_TABLE, |r| {
        r.role_key == role_key
    })
    .expect("ROLE_DEFAULT_THINKING_EFFORT_TABLE must be conflict free")
    .map(|r| r.effort)
}

/// Resolves the effective canonical thinking effort for a task turn:
/// `subagents.<role>.effort` > `providers.<id>.effort` > built-in role default.
/// Explicit `"off"` disables thinking effort without falling back to lower tiers.
pub fn resolve_effective_thinking_effort(
    role_key: &str,
    role_cfg: Option<&SubagentDefaultConfig>,
    provider_entry: &ProviderPoolEntry,
) -> Option<String> {
    if let Some(eff) = normalize_thinking_effort(role_cfg.and_then(|c| c.effort.as_deref())) {
        return if eff == "off" { None } else { Some(eff.to_string()) };
    }
    if let Some(eff) = normalize_thinking_effort(provider_entry.effort.as_deref()) {
        return if eff == "off" { None } else { Some(eff.to_string()) };
    }
    default_thinking_effort_for_role(role_key).map(ToString::to_string)
}

/// 1:1 mapping of canonical thinking effort to AGY CLI `--effort` (`low|medium|high|xhigh|max`).
pub fn map_agy_thinking_effort(effort: &str) -> Option<&'static str> {
    match normalize_thinking_effort(Some(effort))? {
        "off" => None,
        other => Some(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinking_effort_defaults_and_1to1_provider_mappings_are_exact() {
        let codex_entry = make_entry("codex-oauth", "codex-oauth", Some("gpt-6.2-sol"), &["gpt-6.2-sol"]);
        let mut agy_entry = make_entry("agy-native", "agy", Some("gemini-4-neon-medium"), &["gemini-4-neon-medium"]);
        agy_entry.effort = Some("high".into());

        // Built-in role defaults: reviewer/task_review/memory_review/auditor -> medium, worker -> high.
        assert_eq!(
            resolve_effective_thinking_effort("auditor", None, &codex_entry).as_deref(),
            Some("medium")
        );
        assert_eq!(
            resolve_effective_thinking_effort("reviewer", None, &codex_entry).as_deref(),
            Some("medium")
        );
        assert_eq!(
            resolve_effective_thinking_effort("task_review", None, &codex_entry).as_deref(),
            Some("medium")
        );
        assert_eq!(
            resolve_effective_thinking_effort("worker", None, &codex_entry).as_deref(),
            Some("high")
        );
        assert_eq!(resolve_effective_thinking_effort("ceo", None, &codex_entry), None);

        // Explicit role override wins over provider default and role default (including "off").
        let role_low = SubagentDefaultConfig {
            effort: Some("low".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_effective_thinking_effort("reviewer", Some(&role_low), &agy_entry).as_deref(),
            Some("low")
        );
        let role_off = SubagentDefaultConfig {
            effort: Some("off".into()),
            ..Default::default()
        };
        assert_eq!(resolve_effective_thinking_effort("reviewer", Some(&role_off), &agy_entry), None);

        // 1:1 AGY mapping.
        assert_eq!(map_agy_thinking_effort("low"), Some("low"));
        assert_eq!(map_agy_thinking_effort("medium"), Some("medium"));
        assert_eq!(map_agy_thinking_effort("high"), Some("high"));
        assert_eq!(map_agy_thinking_effort("xhigh"), Some("xhigh"));
        assert_eq!(map_agy_thinking_effort("max"), Some("max"));
        assert_eq!(map_agy_thinking_effort("off"), None);
    }

    #[test]
    fn splits_task_review_and_memory_review_routing_keys_with_legacy_reviewer_fallback() {
        let mk_rev = |creator: &str| -> TaskSnapshot {
            serde_json::from_value(serde_json::json!({
                "taskId": "t-rev",
                "title": "rev",
                "directive": "rev",
                "ownerEpoch": 1,
                "status": "queued",
                "turnCount": 1,
                "createdAt": "2026-12-07T00:00:00Z",
                "updatedAt": "2026-12-07T00:00:00Z",
                "subagentRole": "reviewer",
                "creatorId": creator,
            }))
            .expect("valid TaskSnapshot")
        };

        let task_rev = mk_rev("proj-demo:implicit");
        assert_eq!(role_routing_key_for_task(&task_rev), "task_review");

        let mut typed_approval = mk_rev("");
        typed_approval.dispatch_purpose = Some(ha_types::DispatchPurpose {
            kind: DispatchPurposeKind::ApprovalReview,
            source_task_id: Some("t-1".into()),
            target_id: Some("t-1".into()),
            scope_ids: Vec::new(),
        });
        assert_eq!(role_routing_key_for_task(&typed_approval), "task_review");

        let mut typed_mem_rev = mk_rev("");
        typed_mem_rev.dispatch_purpose = Some(ha_types::DispatchPurpose {
            kind: DispatchPurposeKind::MemoryReview,
            source_task_id: None,
            target_id: Some("mem-1:auto".into()),
            scope_ids: Vec::new(),
        });
        assert_eq!(role_routing_key_for_task(&typed_mem_rev), "memory_review");

        let mut typed_mem_rec = mk_rev("");
        typed_mem_rec.dispatch_purpose = Some(ha_types::DispatchPurpose {
            kind: DispatchPurposeKind::MemoryReconcile,
            source_task_id: None,
            target_id: Some("run-1:global".into()),
            scope_ids: Vec::new(),
        });
        assert_eq!(role_routing_key_for_task(&typed_mem_rec), "memory_review");

        let mut defaults = BTreeMap::new();
        defaults.insert(
            "reviewer".to_string(),
            SubagentDefaultConfig {
                provider: Some("legacy-rev".into()),
                ..Default::default()
            },
        );
        // Legacy fallback works when split keys are absent
        assert_eq!(
            resolve_role_default_config("task_review", &defaults)
                .and_then(|c| c.provider.as_deref()),
            Some("legacy-rev")
        );
        assert_eq!(
            resolve_role_default_config("memory_review", &defaults)
                .and_then(|c| c.provider.as_deref()),
            Some("legacy-rev")
        );

        // Explicit task_review & memory_review override legacy reviewer independently
        defaults.insert(
            "task_review".to_string(),
            SubagentDefaultConfig {
                provider: Some("agy-default".into()),
                model: Some("claude-sonnet-4".into()),
                ..Default::default()
            },
        );
        defaults.insert(
            "memory_review".to_string(),
            SubagentDefaultConfig {
                provider: Some("rcc-responses".into()),
                model: Some("gpt-5.4-mini".into()),
                ..Default::default()
            },
        );
        assert_eq!(
            resolve_role_default_config("task_review", &defaults)
                .and_then(|c| c.provider.as_deref()),
            Some("agy-default")
        );
        assert_eq!(
            resolve_role_default_config("memory_review", &defaults)
                .and_then(|c| c.provider.as_deref()),
            Some("rcc-responses")
        );
    }

    fn make_entry(id: &str, kind: &str, model: Option<&str>, models: &[&str]) -> ProviderPoolEntry {
        ProviderPoolEntry {
            id: id.to_string(),
            label: Some(id.to_string()),
            kind: kind.to_string(),
            enabled: true,
            base_url: None,
            api_key: None,
            protocol: None,
            model: model.map(ToString::to_string),
            models: models.iter().map(|s| s.to_string()).collect(),
            headers: BTreeMap::new(),
            timeout_ms: None,
            first_response_timeout_ms: ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
            max_tokens: ha_config::DEFAULT_MAX_OUTPUT_TOKENS,
            prompt_mode: None,
            custom_system_prompt: None,
            effort: None,
            profile: None,
        }
    }

    #[test]
    fn failover_uses_snap_model_override_instead_of_global_default() {
        let codex = make_entry(
            "codex-oauth",
            "codex-oauth",
            Some("gpt-6.2-sol"),
            &["gpt-6.2-sol", "gpt-6.1-terra"],
        );
        let chosen = resolve_model_for_provider_entry(
            &codex,
            Some("gpt-6.1-terra"),
            None,
            None,
            Some("rcc-responses"),
            Some("deepseek-v4.1-flash"),
            Some("codex-oauth"),
        );
        assert_eq!(chosen.as_deref(), Some("gpt-6.1-terra"));
    }

    #[test]
    fn switching_to_codex_without_override_never_leaks_rcc_default_or_role_model() {
        let codex = make_entry(
            "codex-oauth",
            "codex-oauth",
            Some("gpt-6.2-sol"),
            &["gpt-6.2-sol", "gpt-6.1-terra"],
        );
        let chosen = resolve_model_for_provider_entry(
            &codex,
            None,
            Some("deepseek-v4.1-flash"),
            None,
            Some("rcc-responses"),
            Some("deepseek-v4.1-flash"),
            Some("codex-oauth"),
        );
        assert_eq!(chosen.as_deref(), Some("gpt-6.2-sol"));
    }

    #[test]
    fn primary_default_provider_keeps_global_default_model() {
        let rcc = make_entry(
            "rcc-responses",
            "http",
            Some("deepseek-v4.1-flash"),
            &["deepseek-v4.1-flash", "gpt-5.5"],
        );
        let chosen = resolve_model_for_provider_entry(
            &rcc,
            None,
            None,
            None,
            Some("rcc-responses"),
            Some("deepseek-v4.1-flash"),
            None,
        );
        assert_eq!(chosen.as_deref(), Some("deepseek-v4.1-flash"));
    }

    #[test]
    fn fallback_spec_only_returns_explicitly_configured_fallbacks() {
        let mut pool = BTreeMap::new();
        pool.insert("rcc-responses".into(), make_entry("rcc-responses", "http", Some("gpt-5.4"), &[]));
        pool.insert("codex-oauth".into(), make_entry("codex-oauth", "codex-oauth", Some("gpt-6.2-sol"), &[]));
        pool.insert("rcc-anthropic".into(), make_entry("rcc-anthropic", "http", Some("claude"), &[]));

        let mut defaults = BTreeMap::new();
        defaults.insert(
            "ceo".into(),
            SubagentDefaultConfig {
                provider: Some("codex-oauth".into()),
                model: Some("gpt-6.2-sol".into()),
                fallback_providers: vec!["rcc-responses/gpt-5.4".into()],
                ..Default::default()
            },
        );
        defaults.insert(
            "explicit".into(),
            SubagentDefaultConfig {
                provider: Some("codex-oauth".into()),
                model: Some("gpt-6.2-sol".into()),
                ..Default::default()
            },
        );

        let mut tried = HashSet::new();
        tried.insert("codex-oauth".to_string());

        // Explicit role has NO configured fallback and no default fallback -> MUST return None
        let explicit_fb = resolve_next_fallback_provider_spec(
            "explicit",
            &tried,
            &defaults,
            &pool,
            &[],
        );
        assert_eq!(explicit_fb, None);

        // When global default fallback IS configured, role without explicit fallback uses it.
        let explicit_default_fb = resolve_next_fallback_provider_spec(
            "explicit",
            &tried,
            &defaults,
            &pool,
            &["rcc-anthropic/claude".into()],
        );
        assert_eq!(
            explicit_default_fb,
            Some(("rcc-anthropic".into(), Some("claude".into())))
        );

        // CEO role has ONLY rcc-responses/gpt-5.4 configured -> overrides default fallback and stops.
        let first = resolve_next_fallback_provider_spec(
            "ceo",
            &tried,
            &defaults,
            &pool,
            &["rcc-anthropic/claude".into()],
        );
        assert_eq!(first, Some(("rcc-responses".into(), Some("gpt-5.4".into()))));
        tried.insert("rcc-responses".into());

        let second = resolve_next_fallback_provider_spec(
            "ceo",
            &tried,
            &defaults,
            &pool,
            &["rcc-anthropic/claude".into()],
        );
        assert_eq!(second, None, "role fallback must override default fallback instead of falling through");
    }

    #[test]
    fn merge_project_provider_routing_covers_global_fallback_and_overrides() {
        let mut global_roles = BTreeMap::new();
        global_roles.insert(
            "worker".into(),
            SubagentDefaultConfig {
                provider: Some("codex-oauth".into()),
                model: Some("gpt-5.4".into()),
                effort: Some("medium".into()),
                ..Default::default()
            },
        );
        global_roles.insert(
            "task_review".into(),
            SubagentDefaultConfig {
                provider: Some("rcc-anthropic".into()),
                model: Some("claude-sonnet-4-6".into()),
                ..Default::default()
            },
        );

        let eff = merge_project_provider_routing(
            Some("rcc-responses"),
            Some("gpt-5.4"),
            Some("agy-native"),
            Some("gemini-4-hydrogen"),
            &global_roles,
            None,
        );
        assert_eq!(eff.default_provider.as_deref(), Some("rcc-responses"));
        assert_eq!(eff.default_model.as_deref(), Some("gpt-5.4"));
        assert_eq!(eff.default_fallback_provider.as_deref(), Some("agy-native"));
        assert_eq!(eff.default_fallback_model.as_deref(), Some("gemini-4-hydrogen"));
        assert_eq!(eff.subagent_defaults, global_roles);

        let ov_prov = ProjectProviderOverrideConfig {
            default_provider: Some("agy-neon".into()),
            default_model: Some("gemini-3".into()),
            default_fallback_provider: None,
            default_fallback_model: None,
            default_failover_strategy: None,
            subagent_defaults: BTreeMap::new(),
        };
        let eff2 = merge_project_provider_routing(
            Some("rcc-responses"),
            Some("gpt-5.4"),
            Some("agy-native"),
            Some("gemini-4-hydrogen"),
            &global_roles,
            Some(&ov_prov),
        );
        assert_eq!(eff2.default_provider.as_deref(), Some("agy-neon"));
        assert_eq!(eff2.default_model.as_deref(), Some("gemini-3"));
        assert_eq!(eff2.default_fallback_provider.as_deref(), Some("agy-native"));
        assert_eq!(eff2.subagent_defaults["worker"].provider.as_deref(), Some("agy-neon"));
        assert_eq!(eff2.subagent_defaults["worker"].model.as_deref(), Some("gemini-3"));
        assert_eq!(eff2.subagent_defaults["worker"].effort.as_deref(), Some("medium"));
        assert_eq!(eff2.subagent_defaults["task_review"].provider.as_deref(), Some("agy-neon"));

        let mut ov_role_map = BTreeMap::new();
        ov_role_map.insert(
            "worker".into(),
            SubagentDefaultConfig {
                provider: Some("pi-humanagent".into()),
                ..Default::default()
            },
        );
        let ov_role = ProjectProviderOverrideConfig {
            default_provider: None,
            default_model: None,
            default_fallback_provider: None,
            default_fallback_model: None,
            default_failover_strategy: None,
            subagent_defaults: ov_role_map,
        };
        let eff3 = merge_project_provider_routing(
            Some("rcc-responses"),
            Some("gpt-5.4"),
            Some("agy-native"),
            Some("gemini-4-hydrogen"),
            &global_roles,
            Some(&ov_role),
        );
        assert_eq!(eff3.default_provider.as_deref(), Some("rcc-responses"));
        assert_eq!(eff3.default_model.as_deref(), Some("gpt-5.4"));
        assert_eq!(eff3.subagent_defaults["worker"].provider.as_deref(), Some("pi-humanagent"));
        assert_eq!(eff3.subagent_defaults["worker"].model, None);
        assert_eq!(eff3.subagent_defaults["task_review"].provider.as_deref(), Some("rcc-anthropic"));
    }

    #[test]
    fn prune_redundant_project_override_keeps_only_diffs_from_global() {
        let mut global_roles = BTreeMap::new();
        global_roles.insert(
            "worker".into(),
            SubagentDefaultConfig {
                provider: Some("rcc-responses".into()),
                model: Some("auto".into()),
                effort: Some("medium".into()),
                fallback_provider: Some("agy-native".into()),
                fallback_model: Some("gemini-4-hydrogen-medium".into()),
                failover_strategy: Some("on_failure".into()),
                ..Default::default()
            },
        );
        global_roles.insert(
            "auditor".into(),
            SubagentDefaultConfig {
                provider: Some("agy-native".into()),
                model: Some("gemini-4-hydrogen-medium".into()),
                ..Default::default()
            },
        );

        // 1. Exact match with global defaults prunes completely to empty.
        let identical = ProjectProviderOverrideConfig {
            default_provider: Some("rcc-responses".into()),
            default_model: Some("auto".into()),
            default_fallback_provider: Some("omlx-local".into()),
            default_fallback_model: Some("qwen3-32b".into()),
            default_failover_strategy: Some("on_failure".into()),
            subagent_defaults: global_roles.clone(),
        };
        let pruned_empty = prune_redundant_project_provider_override(
            Some("rcc-responses"),
            Some("auto"),
            Some("omlx-local"),
            Some("qwen3-32b"),
            &global_roles,
            identical,
        );
        assert!(pruned_empty.is_empty(), "expected empty override, got {pruned_empty:?}");

        // 2. Same provider + different model keeps ONLY default_model.
        let model_only = ProjectProviderOverrideConfig {
            default_provider: Some("rcc-responses".into()),
            default_model: Some("gpt-5.5".into()),
            default_fallback_provider: None,
            default_fallback_model: None,
            default_failover_strategy: None,
            subagent_defaults: BTreeMap::new(),
        };
        let pruned_model = prune_redundant_project_provider_override(
            Some("rcc-responses"),
            Some("auto"),
            Some("omlx-local"),
            Some("qwen3-32b"),
            &global_roles,
            model_only,
        );
        assert_eq!(pruned_model.default_provider, None);
        assert_eq!(pruned_model.default_model.as_deref(), Some("gpt-5.5"));
        assert!(pruned_model.subagent_defaults.is_empty());

        let eff = merge_project_provider_routing(
            Some("rcc-responses"),
            Some("auto"),
            Some("omlx-local"),
            Some("qwen3-32b"),
            &global_roles,
            Some(&pruned_model),
        );
        assert_eq!(eff.default_provider.as_deref(), Some("rcc-responses"));
        assert_eq!(eff.default_model.as_deref(), Some("gpt-5.5"));
        assert_eq!(eff.subagent_defaults["worker"].provider.as_deref(), Some("rcc-responses"));
        assert_eq!(eff.subagent_defaults["worker"].model.as_deref(), Some("gpt-5.5"));
        assert_eq!(eff.subagent_defaults["auditor"].provider.as_deref(), Some("agy-native"));
        assert_eq!(eff.subagent_defaults["auditor"].model.as_deref(), Some("gemini-4-hydrogen-medium"));

        // 3. Overriding only worker's effort & model keeps ONLY worker with differing fields.
        let mut roles_cand = global_roles.clone();
        roles_cand.get_mut("worker").unwrap().model = Some("deepseek-v4.1-flash".into());
        roles_cand.get_mut("worker").unwrap().effort = Some("high".into());
        let one_role = ProjectProviderOverrideConfig {
            default_provider: Some("rcc-responses".into()),
            default_model: Some("auto".into()),
            default_fallback_provider: None,
            default_fallback_model: None,
            default_failover_strategy: None,
            subagent_defaults: roles_cand,
        };
        let pruned_role = prune_redundant_project_provider_override(
            Some("rcc-responses"),
            Some("auto"),
            Some("omlx-local"),
            Some("qwen3-32b"),
            &global_roles,
            one_role,
        );
        assert_eq!(pruned_role.default_provider, None);
        assert_eq!(pruned_role.default_model, None);
        assert_eq!(pruned_role.subagent_defaults.len(), 1);
        let w = &pruned_role.subagent_defaults["worker"];
        assert_eq!(w.provider, None);
        assert_eq!(w.model.as_deref(), Some("deepseek-v4.1-flash"));
        assert_eq!(w.effort.as_deref(), Some("high"));
        assert_eq!(w.fallback_provider, None);
        assert_eq!(w.fallback_model, None);
        assert_eq!(w.failover_strategy, None);
    }

    #[test]
    fn four_tier_fallback_override_cascades_and_replaces_cleanly() {
        let mut global_roles = BTreeMap::new();
        global_roles.insert(
            "explicit".into(),
            SubagentDefaultConfig {
                provider: Some("rcc-responses".into()),
                model: Some("auto".into()),
                fallback_provider: Some("agy-native".into()),
                fallback_model: Some("gemini-4-hydrogen-medium".into()),
                failover_strategy: Some("on_failure".into()),
                ..Default::default()
            },
        );
        global_roles.insert(
            "worker".into(),
            SubagentDefaultConfig {
                provider: Some("rcc-responses".into()),
                model: Some("auto".into()),
                ..Default::default()
            },
        );

        let mut pool = BTreeMap::new();
        for id in ["codex-oauth", "agy-native", "omlx-local", "global-fb"] {
            pool.insert(id.into(), make_entry(id, "http", Some("m"), &[]));
        }

        // 1. Overriding only project primary default preserves global role fallback AND global default fallback.
        let ov_primary = ProjectProviderOverrideConfig {
            default_provider: Some("codex-oauth".into()),
            default_model: Some("gpt-5.4".into()),
            default_fallback_provider: None,
            default_fallback_model: None,
            default_failover_strategy: None,
            subagent_defaults: BTreeMap::new(),
        };
        let eff1 = merge_project_provider_routing(
            Some("rcc-responses"),
            Some("auto"),
            Some("global-fb"),
            Some("g-model"),
            &global_roles,
            Some(&ov_primary),
        );
        assert_eq!(
            eff1.subagent_defaults["explicit"].fallback_provider.as_deref(),
            Some("agy-native")
        );
        assert_eq!(eff1.default_fallback_provider.as_deref(), Some("global-fb"));

        let mut tried = HashSet::new();
        tried.insert("codex-oauth".into());
        assert_eq!(
            resolve_next_fallback_provider_spec(
                "worker",
                &tried,
                &eff1.subagent_defaults,
                &pool,
                &["global-fb/g-model".into()],
            ),
            Some(("global-fb".into(), Some("g-model".into())))
        );

        // 2. Project default fallback overrides global role fallback (and global default fallback).
        let ov_proj_fb = ProjectProviderOverrideConfig {
            default_provider: None,
            default_model: None,
            default_fallback_provider: Some("omlx-local".into()),
            default_fallback_model: Some("qwen3-32b".into()),
            default_failover_strategy: Some("on_failure".into()),
            subagent_defaults: BTreeMap::new(),
        };
        let eff2 = merge_project_provider_routing(
            Some("rcc-responses"),
            Some("auto"),
            Some("global-fb"),
            Some("g-model"),
            &global_roles,
            Some(&ov_proj_fb),
        );
        assert_eq!(
            eff2.subagent_defaults["explicit"].fallback_provider.as_deref(),
            Some("omlx-local")
        );
        assert_eq!(
            eff2.subagent_defaults["explicit"].fallback_model.as_deref(),
            Some("qwen3-32b")
        );

        // 3. Project role fallback (or disabled) overrides project default fallback.
        let mut role_ov_map = BTreeMap::new();
        role_ov_map.insert(
            "explicit".into(),
            SubagentDefaultConfig {
                failover_strategy: Some("disabled".into()),
                ..Default::default()
            },
        );
        role_ov_map.insert(
            "worker".into(),
            SubagentDefaultConfig {
                fallback_provider: Some("codex-oauth".into()),
                fallback_model: Some("gpt-5.4".into()),
                ..Default::default()
            },
        );
        let ov_both = ProjectProviderOverrideConfig {
            default_provider: None,
            default_model: None,
            default_fallback_provider: Some("omlx-local".into()),
            default_fallback_model: Some("qwen3-32b".into()),
            default_failover_strategy: Some("on_failure".into()),
            subagent_defaults: role_ov_map,
        };
        let eff3 = merge_project_provider_routing(
            Some("rcc-responses"),
            Some("auto"),
            Some("global-fb"),
            Some("g-model"),
            &global_roles,
            Some(&ov_both),
        );
        assert_eq!(eff3.subagent_defaults["explicit"].fallback_provider, None);
        assert_eq!(
            eff3.subagent_defaults["explicit"].failover_strategy.as_deref(),
            Some("disabled")
        );
        assert_eq!(
            eff3.subagent_defaults["worker"].fallback_provider.as_deref(),
            Some("codex-oauth")
        );

        // 4. Explicit project default disabled survives prune_redundant_project_provider_override.
        let pruned_dis = prune_redundant_project_provider_override(
            Some("rcc-responses"),
            Some("auto"),
            Some("global-fb"),
            Some("g-model"),
            &global_roles,
            ProjectProviderOverrideConfig {
                default_provider: None,
                default_model: None,
                default_fallback_provider: None,
                default_fallback_model: None,
                default_failover_strategy: Some("disabled".into()),
                subagent_defaults: BTreeMap::new(),
            },
        );
        assert_eq!(pruned_dis.default_failover_strategy.as_deref(), Some("disabled"));
    }

    #[test]
    fn build_ceo_session_override_config_covers_table_and_prunes_default_model() {
        let existing = SubagentDefaultConfig {
            provider: None,
            model: Some("m1-alt".into()),
            effort: Some("high".into()),
            fallback_provider: Some("fb".into()),
            ..Default::default()
        };
        // Switching back to global default model with empty provider prunes both to None.
        let cleared = build_ceo_session_override_config(
            Some(&existing),
            Some("p1"),
            Some("m1"),
            None,
            Some("m1"),
        );
        assert_eq!(cleared.provider, None);
        assert_eq!(cleared.model, None);
        assert_eq!(cleared.effort.as_deref(), Some("high"));
        assert_eq!(cleared.fallback_provider.as_deref(), Some("fb"));

        // Non-default model on inherited global provider stores model only.
        let model_only = build_ceo_session_override_config(
            Some(&existing),
            Some("p1"),
            Some("m1"),
            None,
            Some("m1-alt"),
        );
        assert_eq!(model_only.provider, None);
        assert_eq!(model_only.model.as_deref(), Some("m1-alt"));

        // Different provider stores both explicitly.
        let both = build_ceo_session_override_config(
            Some(&existing),
            Some("p1"),
            Some("m1"),
            Some("p2"),
            Some("m2"),
        );
        assert_eq!(both.provider.as_deref(), Some("p2"));
        assert_eq!(both.model.as_deref(), Some("m2"));

        // Both empty clears both while preserving effort/fallback.
        let empty = build_ceo_session_override_config(
            Some(&existing),
            Some("p1"),
            Some("m1"),
            Some(""),
            Some(""),
        );
        assert_eq!(empty.provider, None);
        assert_eq!(empty.model, None);
        assert_eq!(empty.effort.as_deref(), Some("high"));
    }
}
