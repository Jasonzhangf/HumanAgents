use ha_types::{ModelEndpointConfig, ProjectConcurrencyConfig, SandboxConfig};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const DEFAULT_CONTEXT_WINDOW_TOKENS: usize = 262_144;
pub const DEFAULT_COMPACT_THRESHOLD_PERCENT: usize = 75;
pub const DEFAULT_CHECKPOINT_INTERVAL_STEPS: usize = 0;
pub const DEFAULT_COMPACT_KEEP_RECENT_STEPS: usize = 20;
pub const DEFAULT_GLOBAL_MAX_CONCURRENCY: usize = 32;
pub const DEFAULT_PROJECT_HIGH_CONCURRENCY: bool = true;
pub const DEFAULT_PROJECT_MAX_CONCURRENCY: usize = 8;
pub const DEFAULT_PROJECT_BERSERK_MODE: bool = false;
pub const DEFAULT_MAX_SESSIONS_MB: u64 = 10240;
pub const DEFAULT_HEADLESS_MAX_SESSIONS_MB: u64 = 1024;
pub const DEFAULT_ULTRA_LOW_POWER_MAX_SESSIONS_MB: u64 = 128;
pub const DEFAULT_AUTO_ARCHIVE_AFTER_DAYS: u64 = 7;
pub const DEFAULT_SUBAGENT_SESSION_RETENTION_DAYS: u64 = 1;
pub const DEFAULT_GLOBAL_SESSION_RETENTION_DAYS: u64 = 7;
pub const DEFAULT_FIRST_RESPONSE_TIMEOUT_MS: u64 = 90_000;
pub const DEFAULT_MAX_OUTPUT_TOKENS: u64 = ha_types::DEFAULT_MAX_OUTPUT_TOKENS;
pub const DEFAULT_STOP_TIMEOUT_MS: u64 = 30_000;

fn default_max_sessions_mb() -> u64 {
    DEFAULT_MAX_SESSIONS_MB
}

fn default_auto_archive_after_days() -> u64 {
    DEFAULT_AUTO_ARCHIVE_AFTER_DAYS
}

fn default_subagent_session_retention_days() -> u64 {
    DEFAULT_SUBAGENT_SESSION_RETENTION_DAYS
}

fn default_global_session_retention_days() -> u64 {
    DEFAULT_GLOBAL_SESSION_RETENTION_DAYS
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPoolEntry {
    pub id: String,
    /// "http" | "codex-oauth" | "agy" | "pi"
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// For `kind = "agy"` / `"pi"`: "humanagent" (inject HumanAgent role prompt & compressed context / checkpoint RPC)
    /// or "native" (use backend default prompt + expose HumanAgent kernel tools via HTTP bridge).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_mode: Option<String>,
    /// Optional deep custom system prompt appended into AGY / provider prompts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_system_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default = "default_first_response_timeout_ms")]
    pub first_response_timeout_ms: u64,
    #[serde(default = "default_max_output_tokens")]
    pub max_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_prompt_cache_key: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cache_retention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anthropic_cache_ttl: Option<String>,
}

fn default_first_response_timeout_ms() -> u64 {
    DEFAULT_FIRST_RESPONSE_TIMEOUT_MS
}

fn default_max_output_tokens() -> u64 {
    DEFAULT_MAX_OUTPUT_TOKENS
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentDefaultConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_model: Option<String>,
    /// Ordered multi-level backup provider chain (each entry is `"providerId"` or `"providerId/model"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_providers: Vec<String>,
    /// Failover strategy: "on_failure" (default when fallback_provider is set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failover_strategy: Option<String>,
}

impl SubagentDefaultConfig {
    pub fn is_empty(&self) -> bool {
        let blank = |s: &Option<String>| s.as_deref().map(str::trim).unwrap_or("").is_empty();
        blank(&self.provider)
            && blank(&self.model)
            && blank(&self.effort)
            && blank(&self.fallback_provider)
            && blank(&self.fallback_model)
            && self
                .fallback_providers
                .iter()
                .all(|s| s.trim().is_empty())
            && blank(&self.failover_strategy)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectProviderOverrideConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_fallback_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_fallback_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_failover_strategy: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub subagent_defaults: BTreeMap<String, SubagentDefaultConfig>,
}

impl ProjectProviderOverrideConfig {
    pub fn is_empty(&self) -> bool {
        let blank = |s: &Option<String>| s.as_deref().map(str::trim).unwrap_or("").is_empty();
        blank(&self.default_provider)
            && blank(&self.default_model)
            && blank(&self.default_fallback_provider)
            && blank(&self.default_fallback_model)
            && blank(&self.default_failover_strategy)
            && self.subagent_defaults.values().all(SubagentDefaultConfig::is_empty)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageGenerationConfig {
    /// Default directory for generated images (defaults to `~/Downloads/humanagent-images`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<PathBuf>,
    /// Automatically push generated images to paired mobile device(s) via ZTerm (default true).
    #[serde(default = "default_true")]
    pub auto_deliver_to_mobile: bool,
    /// Optional default image size (e.g. `"1024x1024"`, `"1536x1024"`, `"1024x1536"`, `"auto"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_size: Option<String>,
    /// Optional default quality (`"low" | "medium" | "high" | "auto"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_quality: Option<String>,
    /// Optional per-provider wire protocol override keyed by `providerId`:
    /// `"openai-images" | "responses-image" | "agy-image" | "none"`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_protocols: BTreeMap<String, String>,
}

impl Default for ImageGenerationConfig {
    fn default() -> Self {
        Self { output_dir: None, auto_deliver_to_mobile: true, default_size: None, default_quality: None, provider_protocols: BTreeMap::new(), }
    }
}

impl ImageGenerationConfig {
    pub fn is_default(&self) -> bool {
        let blank = |s: &Option<String>| s.as_deref().map(str::trim).unwrap_or("").is_empty();
        self.output_dir.is_none()
            && self.auto_deliver_to_mobile
            && blank(&self.default_size)
            && blank(&self.default_quality)
            && self.provider_protocols.is_empty()
    }
}

/// Guaranteed last-resort model provider configuration used by both steady-state
/// routing (`global_fallback_providers`) and sealed Bedrock recovery (`config.bedrock.toml`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SafeBackupProviderConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
}

impl SafeBackupProviderConfig {
    pub fn is_empty(&self) -> bool {
        let blank = |s: &Option<String>| s.as_deref().map(str::trim).unwrap_or("").is_empty();
        blank(&self.provider_id)
            && blank(&self.base_url)
            && blank(&self.protocol)
            && blank(&self.model)
            && blank(&self.api_key)
            && blank(&self.label)
            && self.max_tokens.is_none()
    }

    pub fn summary_tag(&self) -> Option<String> {
        let pid = self
            .provider_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.base_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|_| "safe-backup")
            })?;
        let model = self
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        Some(match model {
            Some(m) => format!("{pid}/{m}"),
            None => pid.to_string(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KernelRuntimeConfig {
    pub data_root: PathBuf,
    pub agent_cwd: PathBuf,
    pub session_root: PathBuf,
    pub logs_root: PathBuf,
    pub plugin_manifest: PathBuf,
    pub port: u16,
    pub host: String,
    #[serde(default)]
    pub headless: bool,
    #[serde(default)]
    pub low_power: bool,
    #[serde(default)]
    pub ultra_low_power: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_power_max_concurrency: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_power_memory_soft_limit_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_power_cpu_soft_limit_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_power_gpu_soft_limit_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_low_power_override: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_ultra_low_power_override: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_path: Option<PathBuf>,
    #[serde(default)]
    pub provider_probe_enabled: bool,
    #[serde(default = "default_provider_probe_interval_secs")]
    pub provider_probe_interval_secs: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub global_fallback_providers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ceo_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advertise_url: Option<String>,
    #[serde(default = "default_max_sessions_mb")]
    pub max_sessions_mb: u64,
    #[serde(default = "default_auto_archive_after_days")]
    pub auto_archive_after_days: u64,
    #[serde(default = "default_subagent_session_retention_days")]
    pub subagent_session_retention_days: u64,
    #[serde(default = "default_global_session_retention_days")]
    pub global_session_retention_days: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sessions_backup_dir: Option<PathBuf>,
    #[serde(default)]
    pub playground_dir: PathBuf,
    pub max_concurrent_tasks: usize,
    #[serde(default = "default_stop_timeout_ms")]
    pub stop_timeout_ms: u64,
    #[serde(default)]
    pub memory_audit_trigger_mode: ha_types::MemoryAuditTriggerMode,
    pub context_window_tokens: usize,
    #[serde(default = "default_compact_threshold_percent")]
    pub compact_threshold_percent: usize,
    #[serde(default = "default_checkpoint_interval_steps")]
    pub checkpoint_interval_steps: usize,
    /// Complete assistant/tool steps retained verbatim at compaction. Zero keeps no tail.
    #[serde(default = "default_compact_keep_recent_steps")]
    pub compact_keep_recent_steps: usize,
    pub default_project_high_concurrency: bool,
    pub default_project_max_concurrency: usize,
    #[serde(default)]
    pub default_project_berserk_mode: bool,
    pub project_concurrency: BTreeMap<String, ProjectConcurrencyConfig>,
    pub sandbox: SandboxConfig,
    pub provider_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_fallback_provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_fallback_model_id: Option<String>,
    pub default_endpoint: ModelEndpointConfig,
    pub endpoints: BTreeMap<String, ModelEndpointConfig>,
    pub providers: BTreeMap<String, ModelEndpointConfig>,
    pub provider_pool: BTreeMap<String, ProviderPoolEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_max_inflight: BTreeMap<String, usize>,
    pub subagent_defaults: BTreeMap<String, SubagentDefaultConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub project_provider_overrides: BTreeMap<String, ProjectProviderOverrideConfig>,
    #[serde(default)]
    pub image_generation: ImageGenerationConfig,
    #[serde(default)]
    pub safe_backup_provider: SafeBackupProviderConfig,
    #[serde(default = "crate::mcp::default_mcp_sources")]
    pub mcp_sources: Vec<String>,
}

impl KernelRuntimeConfig {
    /// Resolves the configured image generation output directory, defaulting to
    /// `~/Downloads/humanagent-images` (or `<data_root>/downloads/humanagent-images` if HOME is unset).
    pub fn effective_image_output_dir(&self) -> PathBuf {
        if let Some(dir) = self.image_generation.output_dir.as_ref() {
            let s = dir.to_string_lossy();
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                if let Some(rest) = trimmed.strip_prefix("~/") {
                    if let Some(home) = ha_types::home_dir() {
                        return home.join(rest);
                    }
                } else if trimmed == "~" {
                    if let Some(home) = ha_types::home_dir() {
                        return home;
                    }
                }
                return PathBuf::from(trimmed);
            }
        }
        if cfg!(target_os = "android") {
            if let Some(root) = std::env::var_os("HA_ANDROID_VISIBLE_ROOT")
                .map(PathBuf::from)
                .filter(|p| !p.as_os_str().is_empty() && p.is_dir())
            {
                let candidate = root.join("humanagent-images");
                if std::fs::create_dir_all(&candidate).is_ok() {
                    return candidate;
                }
            }
            return self.data_root.join("outputs").join("images");
        }
        ha_types::home_dir()
            .map(|h| h.join("Downloads").join("humanagent-images"))
            .unwrap_or_else(|| self.data_root.join("downloads").join("humanagent-images"))
    }
}

fn default_provider_probe_interval_secs() -> u64 {
    0
}

fn default_compact_threshold_percent() -> usize {
    DEFAULT_COMPACT_THRESHOLD_PERCENT
}

fn default_checkpoint_interval_steps() -> usize {
    DEFAULT_CHECKPOINT_INTERVAL_STEPS
}

fn default_compact_keep_recent_steps() -> usize {
    DEFAULT_COMPACT_KEEP_RECENT_STEPS
}

fn default_stop_timeout_ms() -> u64 {
    DEFAULT_STOP_TIMEOUT_MS
}

#[derive(Debug, Default, Clone)]
pub struct ConfigOverrides {
    pub data_root: Option<PathBuf>,
    pub rcc_base_url: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub port: Option<u16>,
    pub host: Option<String>,
    pub headless: Option<bool>,
    pub low_power: Option<bool>,
    pub ultra_low_power: Option<bool>,
    pub config_path: Option<PathBuf>,
    pub low_power_max_concurrency: Option<usize>,
    pub low_power_memory_soft_limit_mb: Option<u64>,
    pub ceo_url: Option<String>,
    pub advertise_url: Option<String>,
    pub max_sessions_mb: Option<u64>,
    pub auto_archive_after_days: Option<u64>,
    pub subagent_session_retention_days: Option<u64>,
    pub global_session_retention_days: Option<u64>,
    pub sessions_backup_dir: Option<PathBuf>,
    pub playground_dir: Option<PathBuf>,
    pub stop_timeout_ms: Option<u64>,
    pub memory_audit_trigger_mode: Option<ha_types::MemoryAuditTriggerMode>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_pool_entry_uses_authoritative_90s_default_and_preserves_explicit_values() {
        assert_eq!(DEFAULT_FIRST_RESPONSE_TIMEOUT_MS, 90_000);

        let defaulted: ProviderPoolEntry = serde_json::from_str(
            r#"{"id":"rcc-responses","kind":"http","enabled":true}"#,
        )
        .expect("omitted firstResponseTimeoutMs must deserialize using schema default");
        assert_eq!(defaulted.first_response_timeout_ms, 90_000);

        let disabled_timer: ProviderPoolEntry = serde_json::from_str(
            r#"{"id":"local-ollama","kind":"http","enabled":true,"firstResponseTimeoutMs":0}"#,
        )
        .expect("explicit 0 firstResponseTimeoutMs must deserialize");
        assert_eq!(disabled_timer.first_response_timeout_ms, 0);

        let custom_timeout: ProviderPoolEntry = serde_json::from_str(
            r#"{"id":"slow-provider","kind":"http","enabled":true,"firstResponseTimeoutMs":120000}"#,
        )
        .expect("explicit custom firstResponseTimeoutMs must deserialize");
        assert_eq!(custom_timeout.first_response_timeout_ms, 120_000);
    }

    #[test]
    fn provider_probe_defaults_to_manual_only_disabled() {
        assert_eq!(default_provider_probe_interval_secs(), 0);
        let cfg_probe_flag: bool = serde_json::from_str("false").unwrap();
        assert!(!cfg_probe_flag);
    }
}
