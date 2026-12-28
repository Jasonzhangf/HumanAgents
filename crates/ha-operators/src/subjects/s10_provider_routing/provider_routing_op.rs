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

// @table:decisions object=ProviderRouting module=provider_routing
pub const DISPATCH_PURPOSE_ROUTING_TABLE: &[(DispatchPurposeKind, Option<&'static str>)] = &[
    (DispatchPurposeKind::ApprovalReview, Some("task_review")),
    (DispatchPurposeKind::MemoryReview, Some("memory_review")),
    (DispatchPurposeKind::MemoryReconcile, Some("memory_review")),
    (DispatchPurposeKind::MemoryAudit, Some("memory")),
    (DispatchPurposeKind::ProviderMonitor, None),
    (DispatchPurposeKind::WakeupRelay, None),
    (DispatchPurposeKind::DeadUpstreamAudit, Some("auditor")),
    (DispatchPurposeKind::DeadUpstreamCleanup, None),
    (DispatchPurposeKind::TechMasterRetrospective, Some("tech_master")),
];

// @table:decisions object=SubagentRoleRoutingOverride module=provider_routing
pub const SUBAGENT_ROLE_ROUTING_OVERRIDE_TABLE: &[(SubagentRole, &'static str)] = &[
    (SubagentRole::Reviewer, "task_review"),
];

// @table:decisions object=RoleDefaultLegacyAlias module=provider_routing
pub const LEGACY_ROLE_DEFAULT_ALIAS_TABLE: &[(&'static str, &'static str)] = &[
    ("task_review", "reviewer"),
    ("memory_review", "reviewer"),
];

// @table:decisions object=ThinkingEffortAlias module=provider_routing
pub const THINKING_EFFORT_ALIAS_TABLE: &[(&'static str, &'static str)] = &[
    ("none", "off"),
    ("min", "minimal"),
    ("med", "medium"),
    ("extra_high", "xhigh"),
    ("extra-high", "xhigh"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleThinkingEffortPolicyRule {
    pub role_key: &'static str,
    pub default_effort: &'static str,
    pub inherits_provider_effort: bool,
    pub fallback_role_key: Option<&'static str>,
}

// @table:decisions object=RoleDefaultThinkingEffort module=provider_routing
pub const ROLE_DEFAULT_THINKING_EFFORT_TABLE: &[RoleThinkingEffortPolicyRule] = &[
    RoleThinkingEffortPolicyRule {
        role_key: "explicit",
        default_effort: "high",
        inherits_provider_effort: true,
        fallback_role_key: None,
    },
    RoleThinkingEffortPolicyRule {
        role_key: "implicit",
        default_effort: "high",
        inherits_provider_effort: true,
        fallback_role_key: Some("explicit"),
    },
    RoleThinkingEffortPolicyRule {
        role_key: "ceo",
        default_effort: "high",
        inherits_provider_effort: true,
        fallback_role_key: None,
    },
    RoleThinkingEffortPolicyRule {
        role_key: "tech_master",
        default_effort: "high",
        inherits_provider_effort: true,
        fallback_role_key: None,
    },
    RoleThinkingEffortPolicyRule {
        role_key: "planner",
        default_effort: "high",
        inherits_provider_effort: true,
        fallback_role_key: Some("explicit"),
    },
    RoleThinkingEffortPolicyRule {
        role_key: "worker",
        default_effort: "medium",
        inherits_provider_effort: false,
        fallback_role_key: None,
    },
    RoleThinkingEffortPolicyRule {
        role_key: "reviewer",
        default_effort: "medium",
        inherits_provider_effort: false,
        fallback_role_key: None,
    },
    RoleThinkingEffortPolicyRule {
        role_key: "task_review",
        default_effort: "medium",
        inherits_provider_effort: false,
        fallback_role_key: None,
    },
    RoleThinkingEffortPolicyRule {
        role_key: "memory_review",
        default_effort: "medium",
        inherits_provider_effort: false,
        fallback_role_key: None,
    },
    RoleThinkingEffortPolicyRule {
        role_key: "auditor",
        default_effort: "medium",
        inherits_provider_effort: false,
        fallback_role_key: None,
    },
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
        if let Some(rk) = pipeline_runtime::lut::lookup_value(DISPATCH_PURPOSE_ROUTING_TABLE, &dp.kind)
            .expect("unique table rule")
            .flatten()
        {
            return rk;
        }
    }
    let routing_subagent = snap.policy_subagent_role();
    if include_subagent || snap.is_tech_master_mode() {
        if let Some(sub) = routing_subagent {
            if let Some(rk) = pipeline_runtime::lut::lookup_value(
                SUBAGENT_ROLE_ROUTING_OVERRIDE_TABLE,
                &sub,
            )
            .expect("SUBAGENT_ROLE_ROUTING_OVERRIDE_TABLE must be conflict free")
            {
                return rk;
            }
            return pipeline_runtime::lut::lookup_value(
                crate::subjects::s7_telemetry::stats_op::SUBAGENT_WORK_ROLE_TABLE,
                &sub,
            )
            .expect("SUBAGENT_WORK_ROLE_TABLE must be conflict free")
            .expect("SUBAGENT_WORK_ROLE_TABLE must cover every SubagentRole");
        }
    }
    let owner = crate::fsm::effective_execution_holder(snap);
    let owner_role = ConsoleAgentRole::from_agent_key(owner);
    appsdk_table_engine::find_rule(
        crate::subjects::s10_provider_routing::policy::INTAKE_AGENT_ROLE_ROUTING_TABLE,
        |r| r.0 == owner_role,
    )
    .expect("INTAKE_AGENT_ROLE_ROUTING_TABLE must be conflict free")
    .expect("INTAKE_AGENT_ROLE_ROUTING_TABLE must cover every ConsoleAgentRole")
    .1
}

/// Resolves the effective `SubagentDefaultConfig` for `role_key`, preserving backward
/// compatibility with legacy `[subagents.reviewer]` when `task_review` or `memory_review`
/// is not explicitly configured.
pub fn resolve_role_default_config<'a>(
    role_key: &str,
    subagent_defaults: &'a BTreeMap<String, SubagentDefaultConfig>,
) -> Option<&'a SubagentDefaultConfig> {
    let legacy_key = match pipeline_runtime::lut::lookup_unique(LEGACY_ROLE_DEFAULT_ALIAS_TABLE, |(key, _)| {
        *key == role_key
    }) {
        Ok((_, legacy)) => Some(*legacy),
        Err("TABLE_NO_MATCH") => None,
        Err(error) => {
            eprintln!("[provider_routing_op] LEGACY_ROLE_DEFAULT_ALIAS_TABLE duplicate keys: {error}");
            None
        }
    };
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
/// `"off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"`.
pub fn normalize_thinking_effort(raw: Option<&str>) -> Option<&'static str> {
    let s = raw?.trim().to_ascii_lowercase();
    if let Some(canonical) = ha_types::THINKING_EFFORT_CANONICAL_VALUES
        .iter()
        .find(|value| **value == s)
    {
        return Some(*canonical);
    }
    match pipeline_runtime::lut::lookup_unique(THINKING_EFFORT_ALIAS_TABLE, |(alias, _)| *alias == s) {
        Ok((_, canonical)) => Some(*canonical),
        Err("TABLE_NO_MATCH") => None,
        Err(error) => {
            eprintln!("[provider_routing_op] THINKING_EFFORT_ALIAS_TABLE duplicate aliases: {error}");
            None
        }
    }
}

/// Looks up the declarative thinking-effort policy rule for a canonical role key.
pub fn lookup_role_thinking_effort_policy(
    role_key: &str,
) -> Option<&'static RoleThinkingEffortPolicyRule> {
    match pipeline_runtime::lut::lookup_unique(ROLE_DEFAULT_THINKING_EFFORT_TABLE, |r| {
        r.role_key == role_key
    }) {
        Ok(rule) => Some(rule),
        Err("TABLE_NO_MATCH") => None,
        Err(error) => {
            eprintln!(
                "[provider_routing_op] ROLE_DEFAULT_THINKING_EFFORT_TABLE duplicate keys: {error}"
            );
            None
        }
    }
}

/// Built-in default thinking effort per role when neither role config nor provider config specifies one:
/// - Orchestrators (`explicit`, `implicit`, `ceo`, `tech_master`, `planner`) default to `"high"`.
/// - Spawned `worker` and all review/audit roles (`reviewer`, `task_review`, `memory_review`, `auditor`) default to `"medium"`.
pub fn default_thinking_effort_for_role(role_key: &str) -> Option<&'static str> {
    lookup_role_thinking_effort_policy(role_key).map(|r| r.default_effort)
}

/// Resolves the effective canonical thinking effort for a task turn:
/// 1. Explicit `subagents.<role>.effort`
/// 2. Policy `fallback_role_key` config effort (e.g. `implicit`/`planner` -> `explicit`)
/// 3. `providers.<id>.effort` (only when policy allows `inherits_provider_effort`)
/// 4. Built-in role default (`high` for orchestrators, `medium` for spawned `worker`/reviewers/auditor).
pub fn resolve_effective_thinking_effort_with_fallback(
    role_key: &str,
    role_cfg: Option<&SubagentDefaultConfig>,
    fallback_role_cfg: Option<&SubagentDefaultConfig>,
    provider_entry: &ProviderPoolEntry,
) -> Option<String> {
    let policy = lookup_role_thinking_effort_policy(role_key);
    if let Some(eff) = normalize_thinking_effort(role_cfg.and_then(|c| c.effort.as_deref())) {
        return Some(eff.to_string());
    }
    if policy.is_some_and(|p| p.fallback_role_key.is_some()) {
        if let Some(eff) =
            normalize_thinking_effort(fallback_role_cfg.and_then(|c| c.effort.as_deref()))
        {
            return Some(eff.to_string());
        }
    }
    if policy.is_none_or(|p| p.inherits_provider_effort) {
        if let Some(eff) = normalize_thinking_effort(provider_entry.effort.as_deref()) {
            return Some(eff.to_string());
        }
    }
    policy.map(|p| p.default_effort.to_string())
}

/// Convenience wrapper without an explicit fallback role config.
pub fn resolve_effective_thinking_effort(
    role_key: &str,
    role_cfg: Option<&SubagentDefaultConfig>,
    provider_entry: &ProviderPoolEntry,
) -> Option<String> {
    resolve_effective_thinking_effort_with_fallback(role_key, role_cfg, None, provider_entry)
}

/// 1:1 mapping of canonical thinking effort to AGY CLI `--effort` (`low|medium|high|xhigh|max`).
pub fn map_agy_thinking_effort(effort: &str) -> Option<&'static str> {
    match normalize_thinking_effort(Some(effort))? {
        "off" => None,
        other => Some(other),
    }
}

#[cfg(test)]
mod thinking_effort_tests {
    use super::*;

    #[test]
    fn normalizes_minimal_and_preserves_explicit_off_sentinel() {
        assert_eq!(normalize_thinking_effort(Some("minimal")), Some("minimal"));
        assert_eq!(normalize_thinking_effort(Some("min")), Some("minimal"));
        assert_eq!(normalize_thinking_effort(Some("none")), Some("off"));
        assert_eq!(normalize_thinking_effort(Some("off")), Some("off"));
        assert_eq!(normalize_thinking_effort(Some("xhigh")), Some("xhigh"));
        assert_eq!(map_agy_thinking_effort("off"), None);
        assert_eq!(map_agy_thinking_effort("minimal"), Some("minimal"));

        let role_off = SubagentDefaultConfig {
            effort: Some("off".into()),
            ..Default::default()
        };
        let entry = ProviderPoolEntry {
            id: "rcc".into(),
            label: None,
            kind: "http".into(),
            enabled: true,
            protocol: Some("responses".into()),
            base_url: None,
            api_key: None,
            profile: None,
            model: Some("gpt-5.4".into()),
            models: vec![],
            headers: Default::default(),
            effort: Some("high".into()),
            prompt_mode: None,
            custom_system_prompt: None,
            timeout_ms: None,
            first_response_timeout_ms: ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
            max_tokens: ha_config::DEFAULT_MAX_OUTPUT_TOKENS,
            send_prompt_cache_key: None,
            prompt_cache_retention: None,
            anthropic_cache_ttl: None,
        };
        assert_eq!(
            resolve_effective_thinking_effort("worker", Some(&role_off), &entry).as_deref(),
            Some("off")
        );

        // Orchestrators default to high and follow user/provider config; spawned worker defaults to medium.
        let unset_entry = ProviderPoolEntry {
            effort: None,
            ..entry.clone()
        };
        assert_eq!(
            resolve_effective_thinking_effort("explicit", None, &unset_entry).as_deref(),
            Some("high")
        );
        assert_eq!(
            resolve_effective_thinking_effort("ceo", None, &unset_entry).as_deref(),
            Some("high")
        );
        assert_eq!(
            resolve_effective_thinking_effort("tech_master", None, &unset_entry).as_deref(),
            Some("high")
        );
        assert_eq!(
            resolve_effective_thinking_effort("implicit", None, &unset_entry).as_deref(),
            Some("high")
        );

        // implicit inherits explicit's user-configured effort when implicit has no own override.
        let explicit_xhigh = SubagentDefaultConfig {
            effort: Some("xhigh".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_effective_thinking_effort_with_fallback(
                "implicit",
                None,
                Some(&explicit_xhigh),
                &unset_entry,
            )
            .as_deref(),
            Some("xhigh")
        );
        let explicit_low = SubagentDefaultConfig {
            effort: Some("low".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_effective_thinking_effort_with_fallback(
                "implicit",
                None,
                Some(&explicit_low),
                &entry,
            )
            .as_deref(),
            Some("low")
        );

        // Spawned worker defaults to medium even if provider default effort is high.
        assert_eq!(
            resolve_effective_thinking_effort("worker", None, &entry).as_deref(),
            Some("medium")
        );
        // Explicit subagents.worker.effort overrides the medium default.
        let worker_high = SubagentDefaultConfig {
            effort: Some("high".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_effective_thinking_effort("worker", Some(&worker_high), &unset_entry)
                .as_deref(),
            Some("high")
        );
    }
}

