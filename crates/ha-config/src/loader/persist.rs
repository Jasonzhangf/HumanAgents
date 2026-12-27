use crate::schema::{
    ProjectProviderOverrideConfig, ProviderPoolEntry, SafeBackupProviderConfig,
    SubagentDefaultConfig,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use super::parse_toml::{parse_simple_toml, serialize_simple_toml};
use super::SUBAGENT_ROLE_KEYS;
use pipeline_runtime::operators::parse_gate;

const PROVIDER_KIND_CANONICAL_TABLE: &[(&[&str], &str)] = &[
    (&["codex-oauth", "codex"], "codex-oauth"),
    (&["agy"], "agy"),
    (&["pi"], "pi"),
    (&["http", "rcc"], "http"),
];

type ProviderFieldAccessor = fn(&ProviderPoolEntry) -> Option<&str>;
type SubagentFieldAccessor = fn(&SubagentDefaultConfig) -> Option<&str>;

const PROVIDER_OPT_STR_FIELD_TABLE: &[(&str, ProviderFieldAccessor)] = &[
    ("label", |e| e.label.as_deref()),
    ("profile", |e| e.profile.as_deref()),
    ("model", |e| e.model.as_deref()),
    ("effort", |e| e.effort.as_deref()),
    ("promptMode", |e| e.prompt_mode.as_deref()),
    ("promptCacheRetention", |e| e.prompt_cache_retention.as_deref()),
    ("anthropicCacheTtl", |e| e.anthropic_cache_ttl.as_deref()),
];

const SUBAGENT_OPT_STR_FIELD_TABLE: &[(&str, SubagentFieldAccessor)] = &[
    ("provider", |c| c.provider.as_deref()),
    ("model", |c| c.model.as_deref()),
    ("effort", |c| c.effort.as_deref()),
    ("fallbackProvider", |c| c.fallback_provider.as_deref()),
    ("fallbackModel", |c| c.fallback_model.as_deref()),
    ("failoverStrategy", |c| c.failover_strategy.as_deref()),
];

fn insert_non_empty_str(map: &mut serde_json::Map<String, Value>, key: &str, raw: Option<&str>) {
    if let Some(s) = parse_gate::first_non_empty(&[raw.as_deref()]) {
        map.insert(key.to_string(), Value::String(s.to_string()));
    }
}

fn write_config_toml_atomic(
    data_root: &Path,
    root: &BTreeMap<String, Value>,
) -> Result<(), String> {
    let path = data_root.join("config.toml");
    let body = serialize_simple_toml(root);
    ha_types::atomic_write_str(&path, &body)
        .map_err(|e| format!("failed to commit config.toml: {e}"))
}

pub fn sanitize_provider_id(raw: &str) -> Result<String, String> {
    let id = raw.trim();
    if id.is_empty() || id.len() > 64 {
        return Err("provider id must be 1..64 characters".into());
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':'))
    {
        return Err("provider id may only contain ASCII letters, digits, '-', '_', ':'".into());
    }
    Ok(id.to_string())
}

/// Upserts a `[providers.<id>]` entry into `<data_root>/config.toml` while preserving all other sections.
pub fn upsert_provider_in_config_toml(
    data_root: &Path,
    entry: &ProviderPoolEntry,
) -> Result<ProviderPoolEntry, String> {
    let clean_id = sanitize_provider_id(&entry.id)?;
    let raw_kind = entry.kind.trim().to_ascii_lowercase();
    let kind = appsdk_table_engine::find_rule(PROVIDER_KIND_CANONICAL_TABLE, |(aliases, _)| {
        aliases.contains(&raw_kind.as_str())
    })
    .expect("PROVIDER_KIND_CANONICAL_TABLE must be conflict-free")
    .map(|(_, canon)| (*canon).to_string())
    .ok_or_else(|| {
            format!(
                "unsupported provider kind: {raw_kind} (expected http|codex-oauth|agy|pi)"
            )
        })?;
    let mut root = fs::read_to_string(data_root.join("config.toml"))
        .map(|raw| parse_simple_toml(&raw))
        .unwrap_or_default();

    let sec_key = format!("providers.{clean_id}");
    let existing_api_key = root
        .get(&sec_key)
        .and_then(|v| v.as_object())
        .and_then(|m| m.get("apiKey"))
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
    let existing_max_in_flight = root
        .get(&sec_key)
        .and_then(|v| v.as_object())
        .and_then(|m| m.get("maxInFlight").or_else(|| m.get("max_in_flight")))
        .and_then(|v| v.as_u64());

    let final_api_key = entry
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or(existing_api_key);

    let mut sec = serde_json::Map::new();
    sec.insert("kind".into(), Value::String(kind.clone()));
    sec.insert("enabled".into(), Value::Bool(entry.enabled));
    if kind == "codex-oauth" {
        let proto = entry
            .protocol
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("codex-responses");
        let url = entry
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("https://chatgpt.com/backend-api");
        sec.insert("protocol".into(), Value::String(proto.to_string()));
        sec.insert("baseUrl".into(), Value::String(url.to_string()));
    } else {
        insert_non_empty_str(&mut sec, "protocol", entry.protocol.as_deref());
        insert_non_empty_str(&mut sec, "baseUrl", entry.base_url.as_deref());
    }
    insert_non_empty_str(&mut sec, "apiKey", final_api_key.as_deref());
    for &(toml_key, getter) in PROVIDER_OPT_STR_FIELD_TABLE {
        insert_non_empty_str(&mut sec, toml_key, getter(entry));
    }
    let clean_models: Vec<Value> = entry
        .models
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| Value::String(s.to_string()))
        .collect();
    if !clean_models.is_empty() {
        sec.insert("models".into(), Value::Array(clean_models));
    }
    if !entry.headers.is_empty() {
        if let Ok(hj) = serde_json::to_string(&entry.headers) {
            sec.insert("headersJson".into(), Value::String(hj));
        }
    }
    if let Some(csp) = entry
        .custom_system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Ok(encoded) = serde_json::to_string(csp) {
            sec.insert("customSystemPromptJson".into(), Value::String(encoded));
        }
    }
    if let Some(t) = entry.timeout_ms.filter(|&x| x > 0) {
        sec.insert("timeoutMs".into(), Value::Number(t.into()));
    }
    sec.insert(
        "firstResponseTimeoutMs".into(),
        Value::Number(entry.first_response_timeout_ms.into()),
    );
    if entry.max_tokens > 0 {
        sec.insert("maxTokens".into(), Value::Number(entry.max_tokens.into()));
    }
    if let Some(send_key) = entry.send_prompt_cache_key {
        sec.insert("sendPromptCacheKey".into(), Value::Bool(send_key));
    }
    if let Some(cap) = existing_max_in_flight {
        sec.insert("maxInFlight".into(), Value::Number(cap.into()));
    }

    root.insert(sec_key, Value::Object(sec));
    write_config_toml_atomic(data_root, &root)?;

    let mut saved = entry.clone();
    saved.id = clean_id;
    saved.kind = kind;
    saved.api_key = final_api_key;
    Ok(saved)
}

/// Updates or removes `maxInFlight` in `[providers.<id>]` inside `<data_root>/config.toml`.
pub fn upsert_provider_max_inflight_in_config_toml(
    data_root: &Path,
    provider_id: &str,
    max_in_flight: Option<usize>,
) -> Result<(), String> {
    let clean_id = sanitize_provider_id(provider_id)?;
    let mut root = fs::read_to_string(data_root.join("config.toml"))
        .map(|raw| parse_simple_toml(&raw))
        .unwrap_or_default();
    let sec_key = format!("providers.{clean_id}");
    let mut sec = root
        .get(&sec_key)
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    sec.remove("max_in_flight");
    match max_in_flight {
        Some(cap) => {
            sec.insert("maxInFlight".into(), Value::Number((cap as u64).into()));
        }
        None => {
            sec.remove("maxInFlight");
        }
    }
    root.insert(sec_key, Value::Object(sec));
    write_config_toml_atomic(data_root, &root)
}

/// Deletes a `[providers.<id>]` section from `<data_root>/config.toml`.
pub fn delete_provider_from_config_toml(
    data_root: &Path,
    provider_id: &str,
) -> Result<bool, String> {
    let clean_id = sanitize_provider_id(provider_id)?;
    let mut root = fs::read_to_string(data_root.join("config.toml"))
        .map(|raw| parse_simple_toml(&raw))
        .unwrap_or_default();
    let removed = root.remove(&format!("providers.{clean_id}")).is_some();
    if removed {
        write_config_toml_atomic(data_root, &root)?;
    }
    Ok(removed)
}

fn serialize_subagent_default_map(
    cfg: &SubagentDefaultConfig,
) -> serde_json::Map<String, Value> {
    let mut map = serde_json::Map::new();
    for &(toml_key, getter) in SUBAGENT_OPT_STR_FIELD_TABLE {
        insert_non_empty_str(&mut map, toml_key, getter(cfg));
    }
    let arr: Vec<Value> = cfg
        .fallback_providers
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| Value::String(s.to_string()))
        .collect();
    if !arr.is_empty() {
        map.insert("fallbackProviders".into(), Value::Array(arr));
    }
    map
}

pub fn sanitize_project_config_key(raw: &str) -> Result<String, String> {
    let key = raw.trim();
    if key.is_empty() || key.len() > 128 {
        return Err("project id must be 1..128 characters".into());
    }
    if key.eq_ignore_ascii_case("global") || key.contains(".subagents.") || key.contains("..") {
        return Err(format!("invalid per-project config key: {key}"));
    }
    if !key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
    {
        return Err(
            "project id may only contain ASCII letters, digits, '-', '_', ':', '.'".into(),
        );
    }
    Ok(key.to_string())
}

/// Updates `[provider] defaultProvider` / `defaultModel` / `defaultFallbackProvider` /
/// `defaultFallbackModel` and `[subagents.<role>]` in `<data_root>/config.toml`.
pub fn update_provider_defaults_in_config_toml(
    data_root: &Path,
    default_provider: Option<&str>,
    default_model: Option<&str>,
    default_fallback_provider: Option<&str>,
    default_fallback_model: Option<&str>,
    subagent_defaults: &BTreeMap<String, SubagentDefaultConfig>,
) -> Result<(), String> {
    let mut root = fs::read_to_string(data_root.join("config.toml"))
        .map(|raw| parse_simple_toml(&raw))
        .unwrap_or_default();

    if default_provider.is_some()
        || default_model.is_some()
        || default_fallback_provider.is_some()
        || default_fallback_model.is_some()
    {
        let entry = root
            .entry("provider".to_string())
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if let Value::Object(map) = entry {
            for (key, opt_val) in [
                ("defaultProvider", default_provider),
                ("defaultModel", default_model),
                ("defaultFallbackProvider", default_fallback_provider),
                ("defaultFallbackModel", default_fallback_model),
            ] {
                if let Some(raw) = opt_val {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        map.remove(key);
                    } else {
                        map.insert(key.into(), Value::String(trimmed.to_string()));
                    }
                }
            }
        }
    }

    for &role in SUBAGENT_ROLE_KEYS {
        let sec_key = format!("subagents.{role}");
        if let Some(cfg) = subagent_defaults.get(role) {
            let map = serialize_subagent_default_map(cfg);
            if map.is_empty() {
                root.remove(&sec_key);
            } else {
                root.insert(sec_key, Value::Object(map));
            }
        }
    }

    write_config_toml_atomic(data_root, &root)
}

/// Persists `[image_generation]` settings and optional per-provider protocol overrides in
/// `<data_root>/config.toml`. When everything matches defaults, removes the section so config stays minimal.
pub fn update_image_generation_config_in_config_toml(
    data_root: &Path,
    cfg: &crate::schema::ImageGenerationConfig,
) -> Result<(), String> {
    let mut root = fs::read_to_string(data_root.join("config.toml"))
        .map(|raw| parse_simple_toml(&raw))
        .unwrap_or_default();

    root.remove("imageGeneration");
    let mut map = serde_json::Map::new();
    if let Some(ref dir) = cfg.output_dir {
        let s = dir.to_string_lossy();
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            map.insert("outputDir".to_string(), Value::String(trimmed.to_string()));
        }
    }
    if !cfg.auto_deliver_to_mobile {
        map.insert("autoDeliverToMobile".to_string(), Value::Bool(false));
    }
    insert_non_empty_str(&mut map, "defaultSize", cfg.default_size.as_deref());
    insert_non_empty_str(&mut map, "defaultQuality", cfg.default_quality.as_deref());
    if map.is_empty() {
        root.remove("image_generation");
    } else {
        root.insert("image_generation".to_string(), Value::Object(map));
    }

    // Replace per-provider image protocol table cleanly.
    root.remove("image_generation.providerProtocols");
    root.remove("image_generation.provider_protocols");
    if !cfg.provider_protocols.is_empty() {
        let mut proto_map = serde_json::Map::new();
        for (pid, proto) in &cfg.provider_protocols {
            let p_id = pid.trim();
            let p_val = proto.trim();
            if !p_id.is_empty() && !p_val.is_empty() && !p_val.eq_ignore_ascii_case("auto") {
                proto_map.insert(p_id.to_string(), Value::String(p_val.to_string()));
            }
        }
        if proto_map.is_empty() {
            root.remove("image_generation.providerProtocols");
        } else {
            root.insert(
                "image_generation.providerProtocols".to_string(),
                Value::Object(proto_map),
            );
        }
    }

    write_config_toml_atomic(data_root, &root)
}

/// Updates `[projects.<id>]` defaultProvider/defaultModel and `[projects.<id>.subagents.<role>]` in
/// `<data_root>/config.toml` while preserving non-provider project keys such as concurrency limits.
pub fn update_project_provider_overrides_in_config_toml(
    data_root: &Path,
    project_id: &str,
    override_cfg: Option<&ProjectProviderOverrideConfig>,
) -> Result<(), String> {
    let clean_pid = sanitize_project_config_key(project_id)?;
    let mut root = fs::read_to_string(data_root.join("config.toml"))
        .map(|raw| parse_simple_toml(&raw))
        .unwrap_or_default();

    let proj_sec_key = format!("projects.{clean_pid}");
    let mut proj_map = match root.get(&proj_sec_key) {
        Some(Value::Object(existing)) => existing.clone(),
        _ => serde_json::Map::new(),
    };
    for legacy_key in [
        "defaultProvider",
        "default_provider",
        "provider",
        "defaultModel",
        "default_model",
        "model",
        "defaultFallbackProvider",
        "default_fallback_provider",
        "defaultFallbackModel",
        "default_fallback_model",
        "defaultFailoverStrategy",
        "default_failover_strategy",
    ] {
        proj_map.remove(legacy_key);
    }
    if let Some(cfg) = override_cfg {
        insert_non_empty_str(&mut proj_map, "defaultProvider", cfg.default_provider.as_deref());
        insert_non_empty_str(&mut proj_map, "defaultModel", cfg.default_model.as_deref());
        insert_non_empty_str(
            &mut proj_map,
            "defaultFallbackProvider",
            cfg.default_fallback_provider.as_deref(),
        );
        insert_non_empty_str(
            &mut proj_map,
            "defaultFallbackModel",
            cfg.default_fallback_model.as_deref(),
        );
        insert_non_empty_str(
            &mut proj_map,
            "defaultFailoverStrategy",
            cfg.default_failover_strategy.as_deref(),
        );
    }
    if proj_map.is_empty() {
        root.remove(&proj_sec_key);
    } else {
        root.insert(proj_sec_key, Value::Object(proj_map));
    }

    for &role in SUBAGENT_ROLE_KEYS {
        let role_sec_key = format!("projects.{clean_pid}.subagents.{role}");
        match override_cfg.and_then(|c| c.subagent_defaults.get(role)) {
            Some(cfg) => {
                let map = serialize_subagent_default_map(cfg);
                if map.is_empty() {
                    root.remove(&role_sec_key);
                } else {
                    root.insert(role_sec_key, Value::Object(map));
                }
            }
            None => {
                root.remove(&role_sec_key);
            }
        }
    }

    write_config_toml_atomic(data_root, &root)
}

/// Persists `[storage].playground_dir` into `<data_root>/config.toml` while preserving all other sections.
pub fn persist_playground_dir(data_root: &Path, playground_dir: &Path) -> Result<(), String> {
    let mut root = fs::read_to_string(data_root.join("config.toml"))
        .map(|raw| parse_simple_toml(&raw))
        .unwrap_or_default();
    let entry = root
        .entry("storage".to_string())
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(serde_json::Map::new());
    }
    if let Some(map) = entry.as_object_mut() {
        map.insert(
            "playground_dir".to_string(),
            Value::String(playground_dir.display().to_string()),
        );
    }
    write_config_toml_atomic(data_root, &root)
}

/// Persists `[safe_backup_provider]` into `<data_root>/config.toml` while preserving all other sections.
pub fn persist_safe_backup_provider_in_config_toml(
    data_root: &Path,
    cfg: Option<&SafeBackupProviderConfig>,
) -> Result<(), String> {
    let mut root = fs::read_to_string(data_root.join("config.toml"))
        .map(|raw| parse_simple_toml(&raw))
        .unwrap_or_default();
    root.remove("safeBackupProvider");
    match cfg.filter(|c| !c.is_empty()) {
        Some(c) => {
            let mut map = serde_json::Map::new();
            insert_non_empty_str(&mut map, "providerId", c.provider_id.as_deref());
            insert_non_empty_str(&mut map, "baseUrl", c.base_url.as_deref());
            insert_non_empty_str(&mut map, "protocol", c.protocol.as_deref());
            insert_non_empty_str(&mut map, "model", c.model.as_deref());
            insert_non_empty_str(&mut map, "apiKey", c.api_key.as_deref());
            insert_non_empty_str(&mut map, "label", c.label.as_deref());
            if let Some(mt) = c.max_tokens {
                map.insert("maxTokens".to_string(), Value::Number(mt.into()));
            }
            root.insert("safe_backup_provider".to_string(), Value::Object(map));
        }
        None => {
            root.remove("safe_backup_provider");
        }
    }
    write_config_toml_atomic(data_root, &root)
}
