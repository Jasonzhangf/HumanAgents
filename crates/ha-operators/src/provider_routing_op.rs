use ha_config::{canonical_provider_id, ProviderPoolEntry, SubagentDefaultConfig};
use ha_types::{ConsoleAgentRole, SubagentRole, TaskSnapshot, DEFAULT_CEO_AGENT_KEY};
use std::collections::{BTreeMap, HashSet};

/// Maps a task snapshot to its canonical role routing key (`planner`, `task_review`,
/// `memory_review`, `worker`, `ceo`, `explicit`, `implicit`, `memory`, or `patrol`).
pub fn role_routing_key_for_task(snap: &TaskSnapshot) -> &'static str {
    if let Some(sub) = snap.subagent_role {
        return match sub {
            SubagentRole::Planner => "planner",
            SubagentRole::Reviewer => {
                let creator = snap.creator_id.as_deref().unwrap_or("");
                if creator.starts_with("framework-memory-reviewer:")
                    || creator.starts_with("framework-memory-reconcile:")
                {
                    "memory_review"
                } else {
                    "task_review"
                }
            }
            SubagentRole::Worker => "worker",
            SubagentRole::Auditor => "auditor",
        };
    }
    let owner = snap
        .current_owner
        .as_deref()
        .filter(|o| *o != "user")
        .or(snap.agent_key.as_deref())
        .unwrap_or(DEFAULT_CEO_AGENT_KEY);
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

/// Resolves the next untried backup `(provider_id, optional_model)` for a task role when
/// the primary (or previous fallback) provider fails.
///
/// For `role_key == "ceo"` (Global CEO Emergency All-Provider Failover):
/// CEO can be configured with its own dedicated provider, and ALL other enabled providers
/// across the role defaults and `provider_pool` serve as its ordered emergency backup pool
/// so CEO can always recover and handle emergencies even when its primary provider is down.
pub fn resolve_next_fallback_provider_spec(
    role_key: &str,
    tried_providers: &HashSet<String>,
    subagent_defaults: &BTreeMap<String, SubagentDefaultConfig>,
    provider_pool: &BTreeMap<String, ProviderPoolEntry>,
    default_provider_id: Option<&str>,
    default_model_id: Option<&str>,
) -> Option<(String, Option<String>)> {
    let is_ceo = role_key == "ceo";
    let role_cfg = resolve_role_default_config(role_key, subagent_defaults);
    let strategy = role_cfg
        .and_then(|c| c.failover_strategy.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("on_failure");
    if !is_ceo && (strategy.eq_ignore_ascii_case("disabled") || strategy.eq_ignore_ascii_case("none")) {
        return None;
    }

    let is_tried = |canon: &str| -> bool {
        tried_providers
            .iter()
            .any(|t| canonical_provider_id(t) == canon)
    };
    let is_enabled = |canon: &str| -> bool {
        provider_pool
            .iter()
            .any(|(k, e)| canonical_provider_id(k) == canon && e.enabled)
    };

    // 1. Explicit role fallback_provider (if configured & untried).
    if let Some(fp) = role_cfg
        .and_then(|c| c.fallback_provider.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let canon = canonical_provider_id(fp).to_string();
        if !is_tried(&canon) && (provider_pool.is_empty() || is_enabled(&canon)) {
            let fm = role_cfg
                .and_then(|c| c.fallback_model.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            return Some((canon, fm));
        }
    }

    // 2. Global default provider (if enabled & untried).
    let global_def = default_provider_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(canonical_provider_id)
        .unwrap_or("rcc-responses");
    if !is_tried(global_def) && is_enabled(global_def) {
        return Some((
            global_def.to_string(),
            default_model_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
        ));
    }

    // 3. CEO Emergency All-Provider Failover: walk all role-configured providers (explicit/implicit/
    //    planner/reviewer/worker), then every remaining enabled provider in `provider_pool`.
    if is_ceo {
        for other_role in [
            "explicit",
            "implicit",
            "planner",
            "task_review",
            "memory_review",
            "reviewer",
            "worker",
        ] {
            if let Some(rcfg) = subagent_defaults.get(other_role) {
                for cand in [
                    (rcfg.provider.as_deref(), rcfg.model.as_deref()),
                    (rcfg.fallback_provider.as_deref(), rcfg.fallback_model.as_deref()),
                ] {
                    if let Some(p) = cand.0.map(str::trim).filter(|s| !s.is_empty()) {
                        let canon = canonical_provider_id(p).to_string();
                        if !is_tried(&canon) && is_enabled(&canon) {
                            let m = cand
                                .1
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToString::to_string);
                            return Some((canon, m));
                        }
                    }
                }
            }
        }
        for (pid, entry) in provider_pool {
            if !entry.enabled {
                continue;
            }
            let canon = canonical_provider_id(pid).to_string();
            if canon == "fake" || is_tried(&canon) {
                continue;
            }
            let m = entry
                .model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| entry.models.first().cloned());
            return Some((canon, m));
        }
    }

    None
}

/// Resolves the backup `(provider_id, optional_model)` for a task role when the primary provider fails.
/// Returns `None` when failover is disabled or no distinct enabled backup provider exists.
pub fn resolve_fallback_provider_spec(
    role_key: &str,
    failed_provider_id: &str,
    subagent_defaults: &BTreeMap<String, SubagentDefaultConfig>,
    provider_pool: &BTreeMap<String, ProviderPoolEntry>,
    default_provider_id: Option<&str>,
    default_model_id: Option<&str>,
) -> Option<(String, Option<String>)> {
    let mut tried = HashSet::new();
    if !failed_provider_id.trim().is_empty() {
        tried.insert(canonical_provider_id(failed_provider_id).to_string());
    }
    resolve_next_fallback_provider_spec(
        role_key,
        &tried,
        subagent_defaults,
        provider_pool,
        default_provider_id,
        default_model_id,
    )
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

    // 1. Explicit per-task or failover `model_override` always takes highest priority.
    if let Some(ov) = clean(snap_model_override) {
        return Some(ov.to_string());
    }

    let entry_canon = canonical_provider_id(&entry.id);
    let default_provider_canon = clean(default_provider_id)
        .map(canonical_provider_id)
        .unwrap_or("rcc-responses");
    let model_supported_by_entry = |m: &str| -> bool {
        entry.models.is_empty() || entry.models.iter().any(|cand| cand == m)
    };

    // 2. Role-configured model only applies if it belongs to this provider (or is in its model catalog).
    if let Some(rm) = clean(role_model) {
        let role_matches_entry = match clean(role_provider) {
            Some(rp) => canonical_provider_id(rp) == entry_canon,
            None => {
                let switched_away = clean(snap_provider_override)
                    .map(|sp| canonical_provider_id(sp) != default_provider_canon)
                    .unwrap_or(false);
                !switched_away && entry_canon == default_provider_canon
            }
        };
        if (role_matches_entry && model_supported_by_entry(rm))
            || (!entry.models.is_empty() && entry.models.iter().any(|cand| cand == rm))
        {
            return Some(rm.to_string());
        }
    }

    // 3. Global default model only applies when targeting the global default provider.
    if let Some(dm) = clean(default_model_id) {
        if entry_canon == default_provider_canon && model_supported_by_entry(dm) {
            return Some(dm.to_string());
        }
    }

    // 4. Provider entry's own configured model, then first catalog entry.
    clean(entry.model.as_deref())
        .map(ToString::to_string)
        .or_else(|| entry.models.first().cloned())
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
/// - Planner and all review/audit roles (`planner`, `reviewer`, `task_review`, `memory_review`, `auditor`) default to `"medium"`.
/// - Coding (`worker`) defaults to `"high"` (capped at high by default; user can override in config).
pub fn default_thinking_effort_for_role(role_key: &str) -> Option<&'static str> {
    match role_key {
        "planner" | "reviewer" | "task_review" | "memory_review" | "auditor" => Some("medium"),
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

/// 1:1 mapping of canonical thinking effort to OpenAI / Codex Responses API `reasoning.effort`.
/// Returns `None` for non-GPT/non-reasoning HTTP models (e.g. DeepSeek/GLM/Qwen) so upstream never 400s.
pub fn map_responses_reasoning_effort(
    protocol: ha_types::ProviderProtocol,
    model: &str,
    effort: &str,
) -> Option<&'static str> {
    let norm = normalize_thinking_effort(Some(effort))?;
    if norm == "off" {
        return None;
    }
    let lower = model.trim().to_ascii_lowercase();
    let is_codex_proto = protocol == ha_types::ProviderProtocol::CodexResponses;
    let is_gpt_or_o = lower.contains("gpt-")
        || lower.contains("codex")
        || lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
        || lower.contains("/o1")
        || lower.contains("/o3")
        || lower.contains("/o4")
        || lower.contains(".o1")
        || lower.contains(".o3")
        || lower.contains(".o4");
    if !is_codex_proto && !is_gpt_or_o {
        return None;
    }
    let supports_xhigh = is_codex_proto
        || lower.contains("codex")
        || lower.contains("gpt-6")
        || lower.contains("gpt-5.2")
        || lower.contains("gpt-5.3")
        || lower.contains("gpt-5.4");
    match norm {
        "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" | "max" => Some(if supports_xhigh { "xhigh" } else { "high" }),
        _ => None,
    }
}

/// 1:1 mapping of canonical thinking effort to AGY CLI `--effort` (`low|medium|high|xhigh|max`).
pub fn map_agy_thinking_effort(effort: &str) -> Option<&'static str> {
    match normalize_thinking_effort(Some(effort))? {
        "off" => None,
        other => Some(other),
    }
}

/// Maps canonical thinking effort to Anthropic Claude `thinking.budget_tokens`.
pub fn map_anthropic_thinking_budget(model: &str, effort: &str) -> Option<u64> {
    if !model.trim().to_ascii_lowercase().contains("claude") {
        return None;
    }
    match normalize_thinking_effort(Some(effort))? {
        "low" => Some(2_048),
        "medium" => Some(8_192),
        "high" => Some(16_384),
        "xhigh" => Some(32_768),
        "max" => Some(65_536),
        _ => None,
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

        // Built-in role defaults: planner/reviewer/task_review/memory_review/auditor -> medium, worker -> high.
        assert_eq!(
            resolve_effective_thinking_effort("planner", None, &codex_entry).as_deref(),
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

        // 1:1 Responses / Codex mapping.
        use ha_types::ProviderProtocol;
        assert_eq!(
            map_responses_reasoning_effort(ProviderProtocol::CodexResponses, "gpt-6.2-sol", "medium"),
            Some("medium")
        );
        assert_eq!(
            map_responses_reasoning_effort(ProviderProtocol::CodexResponses, "gpt-6.2-sol", "xhigh"),
            Some("xhigh")
        );
        assert_eq!(
            map_responses_reasoning_effort(ProviderProtocol::Responses, "gpt-5.4", "high"),
            Some("high")
        );
        assert_eq!(
            map_responses_reasoning_effort(ProviderProtocol::Responses, "o3-mini", "xhigh"),
            Some("high")
        );
        assert_eq!(
            map_responses_reasoning_effort(ProviderProtocol::Responses, "deepseek-v4.1-flash", "high"),
            None
        );

        // 1:1 AGY mapping.
        assert_eq!(map_agy_thinking_effort("low"), Some("low"));
        assert_eq!(map_agy_thinking_effort("medium"), Some("medium"));
        assert_eq!(map_agy_thinking_effort("high"), Some("high"));
        assert_eq!(map_agy_thinking_effort("xhigh"), Some("xhigh"));
        assert_eq!(map_agy_thinking_effort("max"), Some("max"));
        assert_eq!(map_agy_thinking_effort("off"), None);

        // Anthropic Claude budget mapping.
        assert_eq!(map_anthropic_thinking_budget("claude-sonnet-4", "medium"), Some(8_192));
        assert_eq!(map_anthropic_thinking_budget("deepseek-v4.1-flash", "medium"), None);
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

        let mem_rev = mk_rev("framework-memory-reviewer:mem-1:manual");
        assert_eq!(role_routing_key_for_task(&mem_rev), "memory_review");

        let reconcile_rev = mk_rev("framework-memory-reconcile:run-1");
        assert_eq!(role_routing_key_for_task(&reconcile_rev), "memory_review");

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
    fn ceo_emergency_failover_walks_all_enabled_providers() {
        let mut pool = BTreeMap::new();
        pool.insert("rcc-responses".into(), make_entry("rcc-responses", "http", Some("gpt-5.4"), &[]));
        pool.insert("codex-oauth".into(), make_entry("codex-oauth", "codex-oauth", Some("gpt-6.2-sol"), &[]));
        pool.insert("agy-gemini".into(), make_entry("agy-gemini", "agy", Some("gemini-3.1-pro"), &[]));
        let mut disabled = make_entry("disabled-p", "http", Some("m"), &[]);
        disabled.enabled = false;
        pool.insert("disabled-p".into(), disabled);

        let mut defaults = BTreeMap::new();
        defaults.insert(
            "explicit".into(),
            SubagentDefaultConfig {
                provider: Some("codex-oauth".into()),
                model: Some("gpt-6.2-sol".into()),
                ..Default::default()
            },
        );

        let mut tried = HashSet::new();
        tried.insert("rcc-responses".to_string());

        let first = resolve_next_fallback_provider_spec(
            "ceo",
            &tried,
            &defaults,
            &pool,
            Some("rcc-responses"),
            Some("gpt-5.4"),
        );
        assert_eq!(first, Some(("codex-oauth".into(), Some("gpt-6.2-sol".into()))));
        tried.insert("codex-oauth".into());

        let second = resolve_next_fallback_provider_spec(
            "ceo",
            &tried,
            &defaults,
            &pool,
            Some("rcc-responses"),
            Some("gpt-5.4"),
        );
        assert_eq!(second, Some(("agy-gemini".into(), Some("gemini-3.1-pro".into()))));
        tried.insert("agy-gemini".into());

        let third = resolve_next_fallback_provider_spec(
            "ceo",
            &tried,
            &defaults,
            &pool,
            Some("rcc-responses"),
            Some("gpt-5.4"),
        );
        assert_eq!(third, None, "disabled providers must be skipped");
    }
}
