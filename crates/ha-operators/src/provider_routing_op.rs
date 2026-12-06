use ha_config::{canonical_provider_id, ProviderPoolEntry, SubagentDefaultConfig};
use ha_types::{ConsoleAgentRole, SubagentRole, TaskSnapshot, DEFAULT_CEO_AGENT_KEY};
use std::collections::BTreeMap;

/// Maps a task snapshot to its canonical role routing key (`planner`, `reviewer`, `worker`,
/// `ceo`, `explicit`, `implicit`, or `memory`).
pub fn role_routing_key_for_task(snap: &TaskSnapshot) -> &'static str {
    if let Some(sub) = snap.subagent_role {
        return match sub {
            SubagentRole::Planner => "planner",
            SubagentRole::Reviewer => "reviewer",
            SubagentRole::Worker => "worker",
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
    }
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
    let role_cfg = subagent_defaults.get(role_key);
    let strategy = role_cfg
        .and_then(|c| c.failover_strategy.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("on_failure");
    if strategy.eq_ignore_ascii_case("disabled") || strategy.eq_ignore_ascii_case("none") {
        return None;
    }

    let spec = role_cfg
        .and_then(|c| c.fallback_provider.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|fp| {
            let canon = canonical_provider_id(fp).to_string();
            let fm = role_cfg
                .and_then(|c| c.fallback_model.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            (canon, fm)
        })
        .or_else(|| {
            let global_def = default_provider_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(canonical_provider_id)
                .unwrap_or("rcc-responses");
            let failed_canon = canonical_provider_id(failed_provider_id);
            if global_def != failed_canon
                && provider_pool.get(global_def).map(|e| e.enabled).unwrap_or(false)
            {
                Some((global_def.to_string(), default_model_id.map(ToString::to_string)))
            } else {
                None
            }
        })?;

    if !failed_provider_id.is_empty() && canonical_provider_id(failed_provider_id) == spec.0 {
        return None;
    }
    Some(spec)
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
