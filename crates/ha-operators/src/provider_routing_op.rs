use ha_config::{
    canonical_provider_id, ProjectProviderOverrideConfig, ProviderPoolEntry, SubagentDefaultConfig,
};
use ha_types::{ConsoleAgentRole, DispatchPurposeKind, SubagentRole, TaskSnapshot};
use std::collections::{BTreeMap, HashSet};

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
            return match sub {
                SubagentRole::Reviewer => "task_review",
                SubagentRole::Worker => "worker",
                SubagentRole::Auditor => "auditor",
            };
        }
    }
    let owner = crate::fsm::effective_execution_holder(snap);
    match ConsoleAgentRole::from_agent_key(owner) {
        ConsoleAgentRole::Ceo => "ceo",
        ConsoleAgentRole::Explicit => "explicit",
        ConsoleAgentRole::Implicit => "implicit",
        ConsoleAgentRole::Memory => "memory",
        ConsoleAgentRole::Patrol => "patrol",
        ConsoleAgentRole::Auditor => "auditor",
    }
}

/// Resolves the effective `SubagentDefaultConfig` for `role_key`, preserving backward
/// compatibility with legacy `[subagents.reviewer]` when `task_review` or `memory_review`
/// is not explicitly configured.
pub fn resolve_role_default_config<'a>(
    role_key: &str,
    subagent_defaults: &'a BTreeMap<String, SubagentDefaultConfig>,
) -> Option<&'a SubagentDefaultConfig> {
    match role_key {
        "task_review" => subagent_defaults
            .get("task_review")
            .or_else(|| subagent_defaults.get("reviewer")),
        "memory_review" => subagent_defaults
            .get("memory_review")
            .or_else(|| subagent_defaults.get("reviewer")),
        other => subagent_defaults.get(other),
    }
}

/// Pure operator merging global provider defaults and role routing with an optional per-project override.
/// Unconfigured fields and roles inherit global defaults seamlessly.
pub fn merge_project_provider_routing(
    global_default_provider: Option<&str>,
    global_default_model: Option<&str>,
    global_subagent_defaults: &BTreeMap<String, SubagentDefaultConfig>,
    project_override: Option<&ProjectProviderOverrideConfig>,
) -> (
    Option<String>,
    Option<String>,
    BTreeMap<String, SubagentDefaultConfig>,
) {
    let norm = |s: Option<&str>| {
        s.map(str::trim)
            .filter(|v| !v.is_empty())
            .map(ToString::to_string)
    };
    let Some(ov) = project_override.filter(|o| !o.is_empty()) else {
        return (
            norm(global_default_provider),
            norm(global_default_model),
            global_subagent_defaults.clone(),
        );
    };

    let proj_def_prov = norm(ov.default_provider.as_deref());
    let proj_def_model = norm(ov.default_model.as_deref());
    let mut eff_roles = global_subagent_defaults.clone();

    let (eff_default_provider, eff_default_model) = if let Some(ref pid) = proj_def_prov {
        // When a project explicitly overrides defaultProvider, replace the provider on inherited global
        // role slots so global [subagents.<role>] never silently shadows the project's chosen provider,
        // and avoid leaking an incompatible global model ID onto the new provider.
        for cfg in eff_roles.values_mut() {
            cfg.provider = Some(pid.clone());
            cfg.model = proj_def_model.clone();
        }
        (Some(pid.clone()), proj_def_model.clone())
    } else {
        (
            norm(global_default_provider),
            proj_def_model.or_else(|| norm(global_default_model)),
        )
    };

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
        if let Some(fb_prov) = norm(p_cfg.fallback_provider.as_deref()) {
            merged.fallback_provider = Some(fb_prov);
            merged.fallback_model = norm(p_cfg.fallback_model.as_deref());
            merged.failover_strategy = norm(p_cfg.failover_strategy.as_deref())
                .or_else(|| Some("on_failure".to_string()));
        }
        if !p_cfg.fallback_providers.is_empty() {
            merged.fallback_providers = p_cfg
                .fallback_providers
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect();
        }
        eff_roles.insert(role.clone(), merged);
    }

    (eff_default_provider, eff_default_model, eff_roles)
}

/// Resolves the next untried EXPLICITLY CONFIGURED backup `(provider_id, optional_model)` for
/// a task role when the primary provider fails.
/// NEVER auto-falls back to unconfigured pool providers or unrelated roles' providers.
pub fn resolve_next_fallback_provider_spec(
    role_key: &str,
    tried_providers: &HashSet<String>,
    subagent_defaults: &BTreeMap<String, SubagentDefaultConfig>,
    provider_pool: &BTreeMap<String, ProviderPoolEntry>,
    _default_provider_id: Option<&str>,
    _default_model_id: Option<&str>,
) -> Option<(String, Option<String>)> {
    let role_cfg = resolve_role_default_config(role_key, subagent_defaults)?;
    let strategy = role_cfg
        .failover_strategy
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("on_failure");
    // The ordered provider list and the configured legacy entry form one table.
    let rows: Vec<_> = role_cfg.fallback_providers.iter().map(|item| {
        let (p, model) = item.trim().split_once('/').map_or((item.as_str(), None), |(p, m)| (p, Some(m)));
        (p, model)
    }).chain(role_cfg.fallback_provider.as_deref().map(|p| (p, role_cfg.fallback_model.as_deref())))
      .map(|(p, m)| (canonical_provider_id(p.trim()), m.map(str::trim).filter(|m| !m.is_empty())))
      .collect();
    appsdk_table_engine::decide(&rows, appsdk_table_engine::Mode::Ordered, |(id, _)| {
        !strategy.eq_ignore_ascii_case("disabled") && !strategy.eq_ignore_ascii_case("none")
            && !id.is_empty()
            && !tried_providers.iter().any(|t| canonical_provider_id(t) == *id)
            && (provider_pool.is_empty() || provider_pool.iter().any(|(k, e)| canonical_provider_id(k) == *id && e.enabled))
    }, |(id, model)| Ok((id.to_string(), model.map(str::to_owned)))).ok()?.pop()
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
    fn clean<'a>(v: Option<&'a str>) -> Option<&'a str> {
        v.map(str::trim).filter(|s| !s.is_empty())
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
    ORDER.iter().find_map(|s| value(s)).map(str::to_owned)
}

/// Normalizes a configured thinking effort string into the canonical 1:1 slot set:
/// `"off" | "low" | "medium" | "high" | "xhigh" | "max"`.
pub fn normalize_thinking_effort(raw: Option<&str>) -> Option<&'static str> {
    let s = raw?.trim().to_ascii_lowercase();
    match s.as_str() {
        "off" | "none" => Some("off"),
        "low" => Some("low"),
        "medium" | "med" => Some("medium"),
        "high" => Some("high"),
        "xhigh" | "extra_high" | "extra-high" => Some("xhigh"),
        "max" => Some("max"),
        _ => None,
    }
}

/// Built-in default thinking effort per role when neither role config nor provider config specifies one:
/// - All review/audit roles (`reviewer`, `task_review`, `memory_review`, `auditor`) default to `"medium"`.
/// - Coding (`worker`) defaults to `"high"` (capped at high by default; user can override in config).
pub fn default_thinking_effort_for_role(role_key: &str) -> Option<&'static str> {
    match role_key {
        "reviewer" | "task_review" | "memory_review" | "auditor" => Some("medium"),
        "worker" => Some("high"),
        _ => None,
    }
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

        // Explicit role has NO configured fallback -> MUST return None (never rcc-anthropic or default)
        let explicit_fb = resolve_next_fallback_provider_spec(
            "explicit",
            &tried,
            &defaults,
            &pool,
            Some("rcc-responses"),
            Some("gpt-5.4"),
        );
        assert_eq!(explicit_fb, None);

        // CEO role has ONLY rcc-responses/gpt-5.4 configured -> returns it, then stops (never rcc-anthropic)
        let first = resolve_next_fallback_provider_spec(
            "ceo",
            &tried,
            &defaults,
            &pool,
            Some("rcc-responses"),
            Some("gpt-5.4"),
        );
        assert_eq!(first, Some(("rcc-responses".into(), Some("gpt-5.4".into()))));
        tried.insert("rcc-responses".into());

        let second = resolve_next_fallback_provider_spec(
            "ceo",
            &tried,
            &defaults,
            &pool,
            Some("rcc-responses"),
            Some("gpt-5.4"),
        );
        assert_eq!(second, None, "unconfigured pool providers must NEVER be used as fallback");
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

        let (dp, dm, roles) = merge_project_provider_routing(
            Some("rcc-responses"),
            Some("gpt-5.4"),
            &global_roles,
            None,
        );
        assert_eq!(dp.as_deref(), Some("rcc-responses"));
        assert_eq!(dm.as_deref(), Some("gpt-5.4"));
        assert_eq!(roles, global_roles);

        let ov_prov = ProjectProviderOverrideConfig {
            default_provider: Some("agy-neon".into()),
            default_model: Some("gemini-3".into()),
            subagent_defaults: BTreeMap::new(),
        };
        let (dp2, dm2, roles2) = merge_project_provider_routing(
            Some("rcc-responses"),
            Some("gpt-5.4"),
            &global_roles,
            Some(&ov_prov),
        );
        assert_eq!(dp2.as_deref(), Some("agy-neon"));
        assert_eq!(dm2.as_deref(), Some("gemini-3"));
        assert_eq!(roles2["worker"].provider.as_deref(), Some("agy-neon"));
        assert_eq!(roles2["worker"].model.as_deref(), Some("gemini-3"));
        assert_eq!(roles2["worker"].effort.as_deref(), Some("medium"));
        assert_eq!(roles2["task_review"].provider.as_deref(), Some("agy-neon"));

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
            subagent_defaults: ov_role_map,
        };
        let (dp3, dm3, roles3) = merge_project_provider_routing(
            Some("rcc-responses"),
            Some("gpt-5.4"),
            &global_roles,
            Some(&ov_role),
        );
        assert_eq!(dp3.as_deref(), Some("rcc-responses"));
        assert_eq!(dm3.as_deref(), Some("gpt-5.4"));
        assert_eq!(roles3["worker"].provider.as_deref(), Some("pi-humanagent"));
        assert_eq!(roles3["worker"].model, None);
        assert_eq!(roles3["task_review"].provider.as_deref(), Some("rcc-anthropic"));
    }
}
