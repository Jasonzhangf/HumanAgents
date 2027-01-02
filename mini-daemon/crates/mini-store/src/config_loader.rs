//! Pure-Rust zero-dep TOML `[section]`/`key = val` parser matching `~/.humanagent/config.toml`
//! and read-only `~/.rcc` provider pool loader (zero `Cargo.lock` churn).

use crate::error::{StoreError, StoreResult};
use crate::wal::JsonlStore;
use mini_config::provider_config::{
    KernelConfigFile, ProjectProviderOverrideConfig, ProviderPoolEntry, RccConfigFile,
    RccProviderEntry, SubagentDefaultConfig, DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
    DEFAULT_MAX_OUTPUT_TOKENS,
};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

fn strip_toml_comment(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else if b == b'"' {
            in_double = true;
        } else if b == b'\'' {
            in_single = true;
        } else if b == b'#' {
            return &raw[..i];
        }
        i += 1;
    }
    raw
}

fn parse_toml_scalar(val_raw: &str) -> Value {
    if val_raw.len() >= 2 && val_raw.starts_with('"') && val_raw.ends_with('"') {
        let inner = &val_raw[1..val_raw.len() - 1];
        return Value::String(
            serde_json::from_str::<String>(val_raw).unwrap_or_else(|_| inner.to_string()),
        );
    }
    if val_raw.len() >= 2 && val_raw.starts_with('\'') && val_raw.ends_with('\'') {
        return Value::String(val_raw[1..val_raw.len() - 1].to_string());
    }
    if val_raw.starts_with('[') && val_raw.ends_with(']') {
        return serde_json::from_str::<Value>(val_raw)
            .unwrap_or_else(|_| Value::String(val_raw.to_string()));
    }
    if let Ok(b) = val_raw.parse::<bool>() {
        return Value::Bool(b);
    }
    if let Ok(n) = val_raw.parse::<i64>() {
        return Value::Number(n.into());
    }
    if let Ok(f) = val_raw.parse::<f64>() {
        return serde_json::Number::from_f64(f)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(val_raw.to_string()));
    }
    Value::String(val_raw.to_string())
}

/// Lightweight TOML `[section]` and `key = value` parser preserving comments outside quotes.
pub fn parse_simple_toml(raw: &str) -> BTreeMap<String, Value> {
    let mut root = BTreeMap::<String, Value>::new();
    let mut current_section: Option<String> = None;

    for raw_line in raw.lines() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let name = line[1..line.len() - 1].trim().to_string();
            root.entry(name.clone())
                .or_insert_with(|| Value::Object(Map::new()));
            current_section = Some(name);
            continue;
        }
        let Some(eq) = line.find('=') else {
            continue;
        };
        if eq == 0 {
            continue;
        }
        let key = line[..eq].trim().trim_matches('"').trim_matches('\'').to_string();
        let val = parse_toml_scalar(line[eq + 1..].trim());
        if let Some(sec) = &current_section {
            if let Some(Value::Object(map)) = root.get_mut(sec) {
                map.insert(key, val);
            }
        } else {
            root.insert(key, val);
        }
    }
    root
}

fn take_mapped<T>(
    map: &mut Map<String, Value>,
    keys: &[&str],
    extract: impl Fn(&Value) -> Option<T>,
) -> Option<T> {
    for k in keys {
        if let Some(v) = map.remove(*k) {
            if let Some(out) = extract(&v) {
                return Some(out);
            }
        }
    }
    None
}

fn take_str(map: &mut Map<String, Value>, keys: &[&str]) -> Option<String> {
    take_mapped(map, keys, |v| {
        v.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    })
}

fn take_u64(map: &mut Map<String, Value>, keys: &[&str]) -> Option<u64> {
    take_mapped(map, keys, Value::as_u64)
}

fn take_bool(map: &mut Map<String, Value>, keys: &[&str]) -> Option<bool> {
    take_mapped(map, keys, Value::as_bool)
}

fn take_string_vec(map: &mut Map<String, Value>, keys: &[&str]) -> Vec<String> {
    take_mapped(map, keys, |v| {
        v.as_array().map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
    })
    .unwrap_or_default()
}

fn parse_provider_entry(id: String, mut map: Map<String, Value>) -> ProviderPoolEntry {
    let kind = take_str(&mut map, &["kind"]).unwrap_or_else(|| "http".to_string());
    let headers = match map.remove("headers") {
        Some(Value::Object(hmap)) => hmap
            .into_iter()
            .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
            .collect(),
        _ => BTreeMap::new(),
    };
    let entry = ProviderPoolEntry {
        id,
        kind,
        label: take_str(&mut map, &["label"]),
        enabled: take_bool(&mut map, &["enabled"]).unwrap_or(true),
        protocol: take_str(&mut map, &["protocol"]),
        base_url: take_str(&mut map, &["base_url", "baseUrl"]),
        api_key: take_str(&mut map, &["api_key", "apiKey"]),
        profile: take_str(&mut map, &["profile"]),
        model: take_str(&mut map, &["model"]),
        models: take_string_vec(&mut map, &["models"]),
        headers,
        effort: take_str(&mut map, &["effort"]),
        prompt_mode: take_str(&mut map, &["prompt_mode", "promptMode"]),
        custom_system_prompt: take_str(&mut map, &["custom_system_prompt", "customSystemPrompt"]),
        timeout_ms: take_u64(&mut map, &["timeout_ms", "timeoutMs"]),
        first_response_timeout_ms: take_u64(
            &mut map,
            &["first_response_timeout_ms", "firstResponseTimeoutMs"],
        )
        .unwrap_or(DEFAULT_FIRST_RESPONSE_TIMEOUT_MS),
        max_tokens: take_u64(&mut map, &["max_tokens", "maxTokens"])
            .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS),
        send_prompt_cache_key: take_bool(
            &mut map,
            &["send_prompt_cache_key", "sendPromptCacheKey"],
        ),
        prompt_cache_retention: take_str(
            &mut map,
            &["prompt_cache_retention", "promptCacheRetention"],
        ),
        anthropic_cache_ttl: take_str(&mut map, &["anthropic_cache_ttl", "anthropicCacheTtl"]),
        extra: map.into_iter().collect(),
    };
    entry
}

fn parse_subagent_default(mut map: Map<String, Value>) -> SubagentDefaultConfig {
    SubagentDefaultConfig {
        provider: take_str(&mut map, &["provider", "default_provider", "defaultProvider"]),
        model: take_str(&mut map, &["model", "default_model", "defaultModel"]),
        effort: take_str(&mut map, &["effort"]),
        fallback_provider: take_str(&mut map, &["fallback_provider", "fallbackProvider"]),
        fallback_model: take_str(&mut map, &["fallback_model", "fallbackModel"]),
        fallback_providers: take_string_vec(&mut map, &["fallback_providers", "fallbackProviders"]),
        failover_strategy: take_str(&mut map, &["failover_strategy", "failoverStrategy"]),
        extra: map.into_iter().collect(),
    }
}

fn parse_project_override(mut map: Map<String, Value>) -> ProjectProviderOverrideConfig {
    ProjectProviderOverrideConfig {
        default_provider: take_str(&mut map, &["default_provider", "defaultProvider", "provider"]),
        default_model: take_str(&mut map, &["default_model", "defaultModel", "model"]),
        default_fallback_provider: take_str(
            &mut map,
            &["default_fallback_provider", "defaultFallbackProvider"],
        ),
        default_fallback_model: take_str(
            &mut map,
            &["default_fallback_model", "defaultFallbackModel"],
        ),
        default_failover_strategy: take_str(
            &mut map,
            &["default_failover_strategy", "defaultFailoverStrategy"],
        ),
        subagent_defaults: BTreeMap::new(),
        extra: map.into_iter().collect(),
    }
}

#[derive(Clone, Copy)]
enum SectionMatchMode {
    Exact,
    Prefix,
}

#[derive(Clone, Copy)]
enum TomlSectionRoute {
    Provider,
    ProviderPool,
    SubagentDefault,
    ProjectOverride,
    Runtime,
}

// @table:protocols object=TomlSectionRoute module=mini_store dir=in
const TOML_SECTION_ROUTES: &[(&str, SectionMatchMode, TomlSectionRoute)] = &[
    ("provider", SectionMatchMode::Exact, TomlSectionRoute::Provider),
    ("providers.", SectionMatchMode::Prefix, TomlSectionRoute::ProviderPool),
    ("provider_pool.", SectionMatchMode::Prefix, TomlSectionRoute::ProviderPool),
    ("subagents.", SectionMatchMode::Prefix, TomlSectionRoute::SubagentDefault),
    ("subagent_defaults.", SectionMatchMode::Prefix, TomlSectionRoute::SubagentDefault),
    ("projects.", SectionMatchMode::Prefix, TomlSectionRoute::ProjectOverride),
    ("project_provider_overrides.", SectionMatchMode::Prefix, TomlSectionRoute::ProjectOverride),
    ("runtime", SectionMatchMode::Exact, TomlSectionRoute::Runtime),
];

/// Convert a parsed TOML section map into `KernelConfigFile`, preserving unknown sections/keys.
pub fn kernel_config_from_toml_map(mut root: BTreeMap<String, Value>) -> KernelConfigFile {
    let mut cfg = KernelConfigFile::default();
    let mut top = Map::new();
    let mut sections = BTreeMap::new();
    for (k, v) in std::mem::take(&mut root) {
        if let Value::Object(m) = v {
            sections.insert(k, m);
        } else {
            top.insert(k, v);
        }
    }

    cfg.host = take_str(&mut top, &["host"]);
    cfg.port = take_u64(&mut top, &["port"]).and_then(|n| u16::try_from(n).ok());
    cfg.provider_mode = take_str(&mut top, &["provider_mode", "providerMode"]);
    cfg.default_provider_id = take_str(&mut top, &["default_provider_id", "defaultProviderId"]);
    cfg.default_model_id = take_str(&mut top, &["default_model_id", "defaultModelId"]);
    cfg.default_fallback_provider_id = take_str(
        &mut top,
        &["default_fallback_provider_id", "defaultFallbackProviderId"],
    );
    cfg.default_fallback_model_id = take_str(
        &mut top,
        &["default_fallback_model_id", "defaultFallbackModelId"],
    );
    if let Some(cw) = take_u64(&mut top, &["context_window_tokens", "contextWindowTokens"]) {
        cfg.context_window_tokens = cw as usize;
    }
    if let Some(cp) = take_u64(
        &mut top,
        &["compact_threshold_percent", "compactThresholdPercent"],
    ) {
        cfg.compact_threshold_percent = cp as usize;
    }
    let gf = take_string_vec(&mut top, &["global_fallback_providers", "globalFallbackProviders"]);
    if !gf.is_empty() {
        cfg.global_fallback_providers = gf;
    }
    cfg.playground_dir = take_str(&mut top, &["playground_dir", "playgroundDir"]);
    cfg.ceo_url = take_str(&mut top, &["ceo_url", "ceoUrl"]);
    cfg.advertise_url = take_str(&mut top, &["advertise_url", "advertiseUrl"]);
    for (k, v) in top {
        cfg.extra.insert(k, v);
    }

    for (sec, mut map) in sections {
        let matched = appsdk_table_engine::find_rule(TOML_SECTION_ROUTES, |&(pat, mode, _)| {
            match mode {
                SectionMatchMode::Exact => sec == pat,
                SectionMatchMode::Prefix => sec.starts_with(pat),
            }
        })
        .ok()
        .flatten()
        .copied();
        let Some((pat, _, route)) = matched else {
            // Preserve `[sandbox]` and any unknown sections losslessly.
            cfg.extra.insert(sec, Value::Object(map));
            continue;
        };
        let rest = sec.strip_prefix(pat).unwrap_or("").trim();
        match route {
            TomlSectionRoute::Provider => {
                if cfg.default_provider_id.is_none() {
                    cfg.default_provider_id =
                        take_str(&mut map, &["default_provider", "defaultProvider", "default_provider_id", "defaultProviderId"]);
                }
                if cfg.default_model_id.is_none() {
                    cfg.default_model_id =
                        take_str(&mut map, &["default_model", "defaultModel", "default_model_id", "defaultModelId"]);
                }
                if cfg.default_fallback_provider_id.is_none() {
                    cfg.default_fallback_provider_id =
                        take_str(&mut map, &["default_fallback_provider", "defaultFallbackProvider", "default_fallback_provider_id", "defaultFallbackProviderId"]);
                }
                if cfg.default_fallback_model_id.is_none() {
                    cfg.default_fallback_model_id =
                        take_str(&mut map, &["default_fallback_model", "defaultFallbackModel", "default_fallback_model_id", "defaultFallbackModelId"]);
                }
                let has_flat_provider = ["base_url", "baseUrl", "api_key", "apiKey", "kind"]
                    .iter()
                    .any(|k| map.contains_key(*k));
                if has_flat_provider {
                    let entry = parse_provider_entry("default".to_string(), map);
                    if cfg.default_provider_id.is_none() {
                        cfg.default_provider_id = Some(entry.id.clone());
                    }
                    if cfg.default_model_id.is_none() {
                        cfg.default_model_id = entry.model.clone();
                    }
                    cfg.provider_pool.insert(entry.id.clone(), entry);
                } else if !map.is_empty() {
                    cfg.extra.insert(sec, Value::Object(map));
                }
            }
            TomlSectionRoute::ProviderPool => {
                let id = rest.to_string();
                cfg.provider_pool.insert(id.clone(), parse_provider_entry(id, map));
            }
            TomlSectionRoute::SubagentDefault => {
                cfg.subagent_defaults
                    .insert(rest.to_string(), parse_subagent_default(map));
            }
            TomlSectionRoute::ProjectOverride => {
                if let Some((proj, role)) = rest.split_once(".subagents.") {
                    cfg.project_provider_overrides
                        .entry(proj.trim().to_string())
                        .or_default()
                        .subagent_defaults
                        .insert(role.trim().to_string(), parse_subagent_default(map));
                } else {
                    let key = rest.to_string();
                    let mut parsed = parse_project_override(map);
                    if let Some(prev) = cfg.project_provider_overrides.remove(&key) {
                        parsed.subagent_defaults = prev.subagent_defaults;
                    }
                    cfg.project_provider_overrides.insert(key, parsed);
                }
            }
            TomlSectionRoute::Runtime => {
                if cfg.host.is_none() {
                    cfg.host = take_str(&mut map, &["host"]);
                }
                if cfg.port.is_none() {
                    cfg.port = take_u64(&mut map, &["port"]).and_then(|n| u16::try_from(n).ok());
                }
                if cfg.provider_mode.is_none() {
                    cfg.provider_mode = take_str(&mut map, &["provider_mode", "providerMode"]);
                }
                if !map.is_empty() {
                    cfg.extra.insert(sec, Value::Object(map));
                }
            }
        }
    }
    cfg
}

/// Read and parse a `~/.rcc` JSON (or TOML fallback) provider pool config file (read-only).
pub fn load_rcc_config(path: &Path) -> StoreResult<Option<RccConfigFile>> {
    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(StoreError::io(path, e)),
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let val: Value = if trimmed.starts_with('{') {
        serde_json::from_str(trimmed).map_err(|e| StoreError::json(path, e))?
    } else {
        Value::Object(parse_simple_toml(trimmed).into_iter().collect())
    };
    let Value::Object(mut obj) = val else {
        return Err(StoreError::InvalidPath {
            path: path.to_path_buf(),
            reason: "RCC config root must be a JSON/TOML object".to_string(),
        });
    };

    let mut providers = BTreeMap::new();
    for prov_key in ["providers", "provider"] {
        if let Some(Value::Object(pmap)) = obj.remove(prov_key) {
            for (pid, pval) in pmap {
                if let Value::Object(mut pobj) = pval {
                    let entry = RccProviderEntry {
                        id: take_str(&mut pobj, &["id"]).unwrap_or_else(|| pid.clone()),
                        protocol: take_str(&mut pobj, &["protocol"]),
                        base_url: take_str(&mut pobj, &["base_url", "baseUrl"]),
                        api_key: take_str(&mut pobj, &["api_key", "apiKey"]),
                        models: take_string_vec(&mut pobj, &["models"]),
                        enabled: take_bool(&mut pobj, &["enabled"]).unwrap_or(true),
                        extra: pobj.into_iter().collect(),
                    };
                    providers.insert(pid, entry);
                }
            }
        }
    }

    Ok(Some(RccConfigFile {
        host: take_str(&mut obj, &["host"]),
        port: take_u64(&mut obj, &["port"]).and_then(|n| u16::try_from(n).ok()),
        base_url: take_str(&mut obj, &["base_url", "baseUrl"]),
        api_key: take_str(&mut obj, &["api_key", "apiKey"]),
        providers,
        extra: obj.into_iter().collect(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_provider_pointer_sections_and_project_subagents() {
        let toml = r#"
[provider]
defaultProvider = "rcc-responses"
defaultModel = "auto"
defaultFallbackProvider = "rcc-10000"
defaultFallbackModel = "omlx-fallback"

[providers.rcc-responses]
baseUrl = "http://127.0.0.1:4444"
enabled = true
kind = "http"
model = "auto"
protocol = "responses"

[subagents.explicit]
provider = "rcc-responses"
model = "auto"
fallbackProvider = "rcc-10000"

[projects.proj-abc.subagents.worker]
provider = "rcc-10000"
model = "worker-model"
"#;
        let cfg = kernel_config_from_toml_map(parse_simple_toml(toml));
        assert_eq!(cfg.default_provider_id.as_deref(), Some("rcc-responses"));
        assert_eq!(cfg.default_model_id.as_deref(), Some("auto"));
        assert_eq!(cfg.default_fallback_provider_id.as_deref(), Some("rcc-10000"));
        assert_eq!(cfg.default_fallback_model_id.as_deref(), Some("omlx-fallback"));
        assert!(!cfg.provider_pool.contains_key("default"));
        assert!(cfg.provider_pool.contains_key("rcc-responses"));
        assert_eq!(
            cfg.subagent_defaults.get("explicit").and_then(|s| s.provider.as_deref()),
            Some("rcc-responses")
        );
        assert_eq!(
            cfg.project_provider_overrides
                .get("proj-abc")
                .and_then(|p| p.subagent_defaults.get("worker"))
                .and_then(|s| s.model.as_deref()),
            Some("worker-model")
        );
    }
}

impl JsonlStore {
    /// Load and parse `<root>/config.toml` into `KernelConfigFile`, preserving unknown sections/keys.
    pub fn load_kernel_config_toml(&self) -> StoreResult<KernelConfigFile> {
        let Some(raw) = self.read_config_toml()? else {
            return Ok(KernelConfigFile::default());
        };
        Ok(kernel_config_from_toml_map(parse_simple_toml(&raw)))
    }
}
