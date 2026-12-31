//! Shared strongly-typed configuration tunables and passive health snapshot
//! for the sealed slow-evolution Bedrock kernel binary.
//!
//! All numeric defaults match the audited pre-seal baseline constants.
//! Validation bounds live in `ha_operators::bedrock_tunables_op` (`// @chip:circuit-pure`).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Tunable context organization, compaction, and tool-folding thresholds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ContextTunables {
    pub recent_quote_max_chars: usize,
    pub summary_tool_result_threshold_chars: usize,
    pub summary_tool_result_head_chars: usize,
    pub summary_tool_result_tail_chars: usize,
    pub max_summary_omissions: usize,
    pub max_read_image_bytes: usize,
    pub tool_fold_keep_recent: usize,
    pub tool_fold_single_min_chars: usize,
    pub tool_fold_batch_trigger_chars: usize,
    pub tool_fold_preview_max_chars: usize,
    /// Server `inputTokens`-anchored KV-cache block alignment for amortized tool folding (`0` disables).
    pub tool_fold_cache_block_align_tokens: usize,
    /// Minimum context token watermark before amortized tool folding is allowed (`0` disables).
    pub tool_fold_min_context_tokens: usize,
    pub tool_output_inline_default_chars: usize,
    pub tool_output_inline_high_noise_chars: usize,
    /// Offset strictly below `compact_threshold_percent` for gentle context pressure suggestions.
    pub context_watermark_suggest_offset_percent: u8,
    /// Offset strictly below `compact_threshold_percent` for urgent context pressure warnings.
    pub context_watermark_urgent_offset_percent: u8,
    /// Context window percentage ceiling below which cooperative `turn.end` / `steer` retains warm `LiveTurnContext`.
    pub live_context_retain_watermark_percent: u8,
    pub output_reserve_tokens: usize,
    pub recent_inputs_cap: usize,
    pub diagnosis_anomaly_cap: usize,
    pub diagnosis_runnable_cap: usize,
    pub rotation_short_summary_chars: usize,
    pub history_recent: usize,
    pub history_detail_chars: usize,
    pub history_title_chars: usize,
    pub history_summary_chars: usize,
    pub inbox_limit: usize,
    pub intake_recent: usize,
    pub intake_tasks: usize,
    pub abandoned_branches_cap: usize,
    pub thinking_budget_low: usize,
    pub thinking_budget_medium: usize,
    pub thinking_budget_high: usize,
    pub thinking_budget_max: usize,
    pub trace_tool_output_inline_chars: usize,
    pub checkpoint_detail_inline_chars: usize,
    pub checkpoint_key_facts_max: usize,
    pub checkpoint_artifacts_max: usize,
    pub checkpoint_lookup_history_max: usize,
    pub fallback_key_fact_max_chars: usize,
    pub prompt_next_goal_max_chars: usize,
    pub parent_handoff_digest_max_chars: usize,
    pub recent_goals_catalog_limit: usize,
    pub agent_save_keep_recent_steps: usize,
    pub agent_save_verbatim_recent_steps: usize,
    pub agent_save_min_compact_tokens: usize,
    pub agent_save_min_compact_span_steps: usize,
    pub agent_save_max_retained_tail_tokens: usize,
    pub persisted_file_changes_max: usize,
    pub persisted_file_changes_with_diff_max: usize,
    pub persisted_file_change_diff_chars: usize,
    pub journal_tool_output_preview_chars: usize,
    pub semantic_compaction_max_attempts: usize,
    pub compaction_transcript_max_chars: usize,
    pub compaction_journal_entries_scan_max: usize,
    pub intake_first_response_timeout_ms: u64,
    pub cloned_execution_messages_max: usize,
    #[serde(default)]
    pub prompt_section_overrides: BTreeMap<String, String>,
}

impl Default for ContextTunables {
    fn default() -> Self {
        Self {
            recent_quote_max_chars: 12_000,
            summary_tool_result_threshold_chars: 2_048,
            summary_tool_result_head_chars: 1_536,
            summary_tool_result_tail_chars: 448,
            max_summary_omissions: 3,
            max_read_image_bytes: 10 * 1024 * 1024,
            tool_fold_keep_recent: 4,
            tool_fold_single_min_chars: 1_500,
            tool_fold_batch_trigger_chars: 28_000,
            tool_fold_preview_max_chars: 240,
            tool_fold_cache_block_align_tokens: 8_192,
            tool_fold_min_context_tokens: 60_000,
            tool_output_inline_default_chars: 12_000,
            tool_output_inline_high_noise_chars: 8_000,
            context_watermark_suggest_offset_percent: 30,
            context_watermark_urgent_offset_percent: 13,
            live_context_retain_watermark_percent: 45,
            output_reserve_tokens: 4_096,
            recent_inputs_cap: 8,
            diagnosis_anomaly_cap: 10,
            diagnosis_runnable_cap: 8,
            rotation_short_summary_chars: 240,
            history_recent: 10,
            history_detail_chars: 1_024,
            history_title_chars: 50,
            history_summary_chars: 240,
            inbox_limit: 12,
            intake_recent: 6,
            intake_tasks: 12,
            abandoned_branches_cap: 12,
            thinking_budget_low: 2_048,
            thinking_budget_medium: 8_192,
            thinking_budget_high: 16_384,
            thinking_budget_max: 32_768,
            trace_tool_output_inline_chars: 65_536,
            checkpoint_detail_inline_chars: 32_000,
            checkpoint_key_facts_max: 128,
            checkpoint_artifacts_max: 64,
            checkpoint_lookup_history_max: 64,
            fallback_key_fact_max_chars: 600,
            prompt_next_goal_max_chars: 4_000,
            parent_handoff_digest_max_chars: 3_200,
            recent_goals_catalog_limit: 20,
            agent_save_keep_recent_steps: 10,
            agent_save_verbatim_recent_steps: 3,
            agent_save_min_compact_tokens: 16_000,
            agent_save_min_compact_span_steps: 5,
            agent_save_max_retained_tail_tokens: 10_000,
            persisted_file_changes_max: 64,
            persisted_file_changes_with_diff_max: 16,
            persisted_file_change_diff_chars: 4_000,
            journal_tool_output_preview_chars: 2_048,
            semantic_compaction_max_attempts: 2,
            compaction_transcript_max_chars: 24_000,
            compaction_journal_entries_scan_max: 160,
            intake_first_response_timeout_ms: 15_000,
            cloned_execution_messages_max: 24,
            prompt_section_overrides: BTreeMap::new(),
        }
    }
}

/// Tunable reasoning turn-loop guardrails, retries, and scheduling limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TurnLoopTunables {
    pub anti_spin_window_ms: u64,
    pub anti_spin_max_starts: usize,
    pub max_empty_response_retries: usize,
    pub max_transient_retries: usize,
    pub transient_retries_before_failover: usize,
    pub max_consecutive_tool_failures: usize,
    pub min_fitted_output_tokens: usize,
    pub output_cap_safety_margin_tokens: usize,
    pub role_step_reminder_threshold: usize,
    pub repeat_tool_gentle_threshold: usize,
    pub repeat_tool_detailed_threshold: usize,
    pub worker_readonly_gentle_threshold: usize,
    pub worker_readonly_detailed_threshold: usize,
    pub notification_coalesce_window_ms: u64,
    pub max_live_implicit_sessions_per_project: usize,
    pub sse_reasoning_flush_ms: u64,
    pub error_storm_max_keys: usize,
    pub error_storm_breaker_streak: u32,
    pub error_storm_heartbeat_ms: u64,
}

impl Default for TurnLoopTunables {
    fn default() -> Self {
        Self {
            anti_spin_window_ms: 120_000,
            anti_spin_max_starts: 6,
            max_empty_response_retries: 5,
            max_transient_retries: 10,
            transient_retries_before_failover: 3,
            max_consecutive_tool_failures: 3,
            min_fitted_output_tokens: 1_024,
            output_cap_safety_margin_tokens: 1_024,
            role_step_reminder_threshold: 10,
            repeat_tool_gentle_threshold: 3,
            repeat_tool_detailed_threshold: 5,
            worker_readonly_gentle_threshold: 10,
            worker_readonly_detailed_threshold: 16,
            notification_coalesce_window_ms: 60_000,
            max_live_implicit_sessions_per_project: 8,
            sse_reasoning_flush_ms: 120,
            error_storm_max_keys: 256,
            error_storm_breaker_streak: 8,
            error_storm_heartbeat_ms: 60_000,
        }
    }
}

/// Tunable dynamic plugin host, sidecar, Wasm sandbox, and upgrade-inbox parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginHostTunables {
    pub observation_window_ms: u64,
    pub observing_failure_threshold: u32,
    pub healthy_version_retention: usize,
    pub default_drain_timeout_ms: u64,
    pub default_health_timeout_ms: u64,
    pub default_rpc_timeout_ms: u64,
    pub sidecar_shutdown_rpc_timeout_ms: u64,
    pub sidecar_uds_poll_interval_ms: u64,
    pub wasm_operator_fuel_limit: u64,
    pub wasm_max_io_bytes: usize,
    pub rehearsal_latency_sample_cap: usize,
    #[serde(default)]
    pub upgrade_target_category_overrides: BTreeMap<String, String>,
}

impl Default for PluginHostTunables {
    fn default() -> Self {
        Self {
            observation_window_ms: 300_000,
            observing_failure_threshold: 3,
            healthy_version_retention: 3,
            default_drain_timeout_ms: 15_000,
            default_health_timeout_ms: 5_000,
            default_rpc_timeout_ms: 30_000,
            sidecar_shutdown_rpc_timeout_ms: 250,
            sidecar_uds_poll_interval_ms: 20,
            wasm_operator_fuel_limit: 2_000_000,
            wasm_max_io_bytes: 262_144,
            rehearsal_latency_sample_cap: 512,
            upgrade_target_category_overrides: BTreeMap::new(),
        }
    }
}

/// Tunable storage, archive retention, cache capacity, and boot/recovery safety limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StorageBootTunables {
    pub auto_archive_after_days: u64,
    pub daily_backup_retention_days: usize,
    pub debug_log_limit_mb: u64,
    pub compaction_cadence_hours: u64,
    pub snapshot_cache_capacity: usize,
    pub seq_cache_capacity: usize,
    pub checkpoint_index_batch_size: usize,
    pub startup_storm_window_secs: u64,
    pub startup_storm_threshold: usize,
    pub poison_pill_crash_threshold: u32,
    pub poison_pill_retry_threshold: u32,
    pub graceful_restart_max_wait_ms: u64,
}

impl Default for StorageBootTunables {
    fn default() -> Self {
        Self {
            auto_archive_after_days: 7,
            daily_backup_retention_days: 30,
            debug_log_limit_mb: 100,
            compaction_cadence_hours: 24,
            snapshot_cache_capacity: 2_048,
            seq_cache_capacity: 4_096,
            checkpoint_index_batch_size: 100,
            startup_storm_window_secs: 300,
            // Pause auto-resume after 3 unplanned restarts within the window, well before any
            // destructive per-task action; requires explicit human confirmation to continue.
            startup_storm_threshold: 3,
            poison_pill_crash_threshold: 3,
            poison_pill_retry_threshold: 10,
            graceful_restart_max_wait_ms: 15_000,
        }
    }
}

/// Unified hot-reloadable configuration surface for the sealed Bedrock kernel binary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BedrockTunables {
    pub context: ContextTunables,
    pub turn_loop: TurnLoopTunables,
    pub plugin_host: PluginHostTunables,
    pub storage_and_boot: StorageBootTunables,
}

/// Read-only passive health snapshot of the sealed Bedrock kernel.
/// Never triggers automatic code changes or restarts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BedrockHealthSnapshot {
    pub kv_cache_prefix_hit_rate_pct: f64,
    pub compaction_trigger_count: u64,
    pub turn_stall_or_timeout_count: u64,
    pub boot_recovery_quarantine_count: u64,
    pub lease_epoch_conflict_count: u64,
    pub observing_plugins_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed_bedrock_version: Option<String>,
    pub healthy: bool,
    #[serde(default)]
    pub anomalies: Vec<String>,
    pub captured_at_ms: u64,
}
