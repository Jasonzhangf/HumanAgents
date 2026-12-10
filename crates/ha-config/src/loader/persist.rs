use crate::schema::{ProviderPoolEntry, SubagentDefaultConfig};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use super::parse_toml::{parse_simple_toml, serialize_simple_toml};

fn write_config_toml_atomic(
    data_root: &Path,
    root: &BTreeMap<String, Value>,
) -> Result<(), String> {
    let _ = fs::create_dir_all(data_root);
    let path = data_root.join("config.toml");
    let tmp = data_root.join(format!("config.toml.tmp.{}", std::process::id()));
    let body = serialize_simple_toml(root);
    fs::write(&tmp, body).map_err(|e| format!("failed to write temp config.toml: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("failed to commit config.toml: {e}"))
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
    let kind = match entry.kind.trim().to_ascii_lowercase().as_str() {
        "codex-oauth" | "codex" => "codex-oauth".to_string(),
        "agy" => "agy".to_string(),
        "http" | "rcc" => "http".to_string(),
        other => {
            return Err(format!(
                "unsupported provider kind: {other} (expected http|codex-oauth|agy)"
            ))
        }
    };
    let mut root = fs::read_to_string(data_root.join("config.toml"))
        .map(|raw| parse_simple_toml(&raw))
        .unwrap_or_default();

    let sec_key = format!("providers.{clean_id}");
    // Preserve existing apiKey if caller omitted apiKey while editing an existing HTTP entry
    let existing_api_key = root
        .get(&sec_key)
        .and_then(|v| v.as_object())
        .and_then(|m| m.get("apiKey"))
        .and_then(|v| v.as_str())
        .map(ToString::to_string);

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
    if let Some(ref lbl) = entry
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sec.insert("label".into(), Value::String((*lbl).to_string()));
    }
    if kind == "codex-oauth" {
        let proto = entry
            .protocol
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("codex-responses");
        sec.insert("protocol".into(), Value::String(proto.to_string()));
        let url = entry
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("https://chatgpt.com/backend-api");
        sec.insert("baseUrl".into(), Value::String(url.to_string()));
    } else {
        if let Some(ref proto) = entry
            .protocol
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            sec.insert("protocol".into(), Value::String((*proto).to_string()));
        }
        if let Some(ref url) = entry
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            sec.insert("baseUrl".into(), Value::String((*url).to_string()));
        }
    }
    if let Some(ref key) = final_api_key {
        sec.insert("apiKey".into(), Value::String(key.clone()));
    }
    if let Some(ref prof) = entry
        .profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sec.insert("profile".into(), Value::String((*prof).to_string()));
    }
    if let Some(ref model) = entry
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sec.insert("model".into(), Value::String((*model).to_string()));
    }
    let clean_models: Vec<String> = entry
        .models
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    if !clean_models.is_empty() {
        sec.insert(
            "models".into(),
            Value::Array(clean_models.iter().cloned().map(Value::String).collect()),
        );
    }
    if !entry.headers.is_empty() {
        if let Ok(hj) = serde_json::to_string(&entry.headers) {
            sec.insert("headersJson".into(), Value::String(hj));
        }
    }
    if let Some(ref effort) = entry
        .effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sec.insert("effort".into(), Value::String((*effort).to_string()));
    }
    if let Some(ref pm) = entry
        .prompt_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sec.insert("promptMode".into(), Value::String((*pm).to_string()));
    }
    if let Some(ref csp) = entry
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

    root.insert(sec_key, Value::Object(sec));
    write_config_toml_atomic(data_root, &root)?;

    let mut saved = entry.clone();
    saved.id = clean_id;
    saved.kind = kind;
    saved.api_key = final_api_key;
    Ok(saved)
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

/// Updates `[provider] defaultProvider` / `defaultModel` and `[subagents.<role>]` in `<data_root>/config.toml`.
pub fn update_provider_defaults_in_config_toml(
    data_root: &Path,
    default_provider: Option<&str>,
    default_model: Option<&str>,
    subagent_defaults: &BTreeMap<String, SubagentDefaultConfig>,
) -> Result<(), String> {
    let mut root = fs::read_to_string(data_root.join("config.toml"))
        .map(|raw| parse_simple_toml(&raw))
        .unwrap_or_default();

    if default_provider.is_some() || default_model.is_some() {
        let entry = root
            .entry("provider".to_string())
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if let Value::Object(map) = entry {
            if let Some(dp) = default_provider {
                let trimmed = dp.trim();
                if trimmed.is_empty() {
                    map.remove("defaultProvider");
                } else {
                    map.insert("defaultProvider".into(), Value::String(trimmed.to_string()));
                }
            }
            if let Some(dm) = default_model {
                let trimmed = dm.trim();
                if trimmed.is_empty() {
                    map.remove("defaultModel");
                } else {
                    map.insert("defaultModel".into(), Value::String(trimmed.to_string()));
                }
            }
        }
    }

    for role in [
        "worker",
        "planner",
        "reviewer",
        "task_review",
        "memory_review",
        "auditor",
        "ceo",
        "explicit",
        "implicit",
        "memory",
        "patrol",
    ] {
        let sec_key = format!("subagents.{role}");
        if let Some(cfg) = subagent_defaults.get(role) {
            let mut map = serde_json::Map::new();
            if let Some(ref p) = cfg
                .provider
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                map.insert("provider".into(), Value::String((*p).to_string()));
            }
            if let Some(ref m) = cfg
                .model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                map.insert("model".into(), Value::String((*m).to_string()));
            }
            if let Some(ref eff) = cfg
                .effort
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                map.insert("effort".into(), Value::String((*eff).to_string()));
            }
            if let Some(ref fp) = cfg
                .fallback_provider
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                map.insert("fallbackProvider".into(), Value::String((*fp).to_string()));
            }
            if let Some(ref fm) = cfg
                .fallback_model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                map.insert("fallbackModel".into(), Value::String((*fm).to_string()));
            }
            if !cfg.fallback_providers.is_empty() {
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
            }
            if let Some(ref fs) = cfg
                .failover_strategy
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                map.insert("failoverStrategy".into(), Value::String((*fs).to_string()));
            }
            if map.is_empty() {
                root.remove(&sec_key);
            } else {
                root.insert(sec_key, Value::Object(map));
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
