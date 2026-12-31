// @chip:circuit-pure
// @evolution:slow-bedrock
//! Pure zero-IO bounds, clamping, strict validation, and relative watermark math
//! for `BedrockTunables`.

use ha_types::circuit_ops::{mux2_lazy, when};
use ha_types::BedrockTunables;

pub const ALLOWED_UPGRADE_OVERRIDE_CATEGORIES: &[&str] = &[
    "low_risk_plugin",
    "high_risk_plugin",
    "kernel_ota",
];

macro_rules! check_max {
    ($errs:expr, $field:literal, $val:expr, $max:expr) => {
        when($val > $max, || {
            $errs.push(format!(
                "{}={} out of allowed range [0..={}]",
                $field, $val, $max
            ));
        });
    };
}

macro_rules! check_range {
    ($errs:expr, $field:literal, $val:expr, $min:expr, $max:expr) => {
        when($val < $min || $val > $max, || {
            $errs.push(format!(
                "{}={} out of allowed range [{}..={}]",
                $field, $val, $min, $max
            ));
        });
    };
}

/// Safe boot-time clamping so legacy or partial `runtime-settings.json` can never brick startup.
pub fn clamp_bedrock_tunables(mut raw: BedrockTunables) -> BedrockTunables {
    let c = &mut raw.context;
    c.recent_quote_max_chars = c.recent_quote_max_chars.clamp(0, 64_000);
    c.summary_tool_result_threshold_chars = c.summary_tool_result_threshold_chars.clamp(512, 16_384);
    c.summary_tool_result_head_chars = c
        .summary_tool_result_head_chars
        .clamp(256, c.summary_tool_result_threshold_chars.saturating_sub(128).max(256));
    let tail_max = c
        .summary_tool_result_threshold_chars
        .saturating_sub(c.summary_tool_result_head_chars)
        .max(128);
    c.summary_tool_result_tail_chars = c.summary_tool_result_tail_chars.clamp(128, tail_max.min(4_096));
    c.max_summary_omissions = c.max_summary_omissions.clamp(1, 8);
    c.max_read_image_bytes = c.max_read_image_bytes.clamp(1_048_576, 52_428_800);
    c.tool_fold_keep_recent = c.tool_fold_keep_recent.clamp(1, 20);
    c.tool_fold_single_min_chars = c.tool_fold_single_min_chars.clamp(256, 16_384);
    c.tool_fold_batch_trigger_chars = c.tool_fold_batch_trigger_chars.clamp(4_000, 200_000);
    c.tool_fold_preview_max_chars = c.tool_fold_preview_max_chars.clamp(64, 2_000);
    c.tool_fold_cache_block_align_tokens = c.tool_fold_cache_block_align_tokens.clamp(0, 65_536);
    c.tool_fold_min_context_tokens = c.tool_fold_min_context_tokens.clamp(0, 200_000);
    c.tool_output_inline_default_chars = c.tool_output_inline_default_chars.clamp(2_000, 64_000);
    c.tool_output_inline_high_noise_chars = c
        .tool_output_inline_high_noise_chars
        .clamp(2_000, c.tool_output_inline_default_chars);
    c.context_watermark_suggest_offset_percent = c.context_watermark_suggest_offset_percent.clamp(10, 50);
    c.context_watermark_urgent_offset_percent = c
        .context_watermark_urgent_offset_percent
        .clamp(5, c.context_watermark_suggest_offset_percent.saturating_sub(1).max(5));
    c.live_context_retain_watermark_percent = c.live_context_retain_watermark_percent.clamp(15, 85);
    c.output_reserve_tokens = c.output_reserve_tokens.clamp(1_024, 65_536);
    c.recent_inputs_cap = c.recent_inputs_cap.clamp(2, 64);
    c.diagnosis_anomaly_cap = c.diagnosis_anomaly_cap.clamp(2, 50);
    c.diagnosis_runnable_cap = c.diagnosis_runnable_cap.clamp(2, 50);
    c.rotation_short_summary_chars = c.rotation_short_summary_chars.clamp(80, 1_000);
    c.history_recent = c.history_recent.clamp(2, 50);
    c.history_detail_chars = c.history_detail_chars.clamp(256, 8_192);
    c.history_title_chars = c.history_title_chars.clamp(20, 160);
    c.history_summary_chars = c.history_summary_chars.clamp(80, 1_024);
    c.inbox_limit = c.inbox_limit.clamp(2, 64);
    c.intake_recent = c.intake_recent.clamp(1, 32);
    c.intake_tasks = c.intake_tasks.clamp(2, 64);
    c.abandoned_branches_cap = c.abandoned_branches_cap.clamp(2, 50);
    c.thinking_budget_low = c.thinking_budget_low.clamp(0, 65_536);
    c.thinking_budget_medium = c.thinking_budget_medium.clamp(0, 65_536);
    c.thinking_budget_high = c.thinking_budget_high.clamp(0, 131_072);
    c.thinking_budget_max = c.thinking_budget_max.clamp(0, 131_072);
    c.trace_tool_output_inline_chars = c.trace_tool_output_inline_chars.clamp(8_192, 262_144);
    c.checkpoint_detail_inline_chars = c.checkpoint_detail_inline_chars.clamp(4_000, 131_072);
    c.checkpoint_key_facts_max = c.checkpoint_key_facts_max.clamp(16, 512);
    c.checkpoint_artifacts_max = c.checkpoint_artifacts_max.clamp(16, 256);
    c.checkpoint_lookup_history_max = c.checkpoint_lookup_history_max.clamp(16, 256);
    c.fallback_key_fact_max_chars = c.fallback_key_fact_max_chars.clamp(120, 2_000);
    c.prompt_next_goal_max_chars = c.prompt_next_goal_max_chars.clamp(600, 16_000);
    c.parent_handoff_digest_max_chars = c.parent_handoff_digest_max_chars.clamp(600, 12_000);
    c.recent_goals_catalog_limit = c.recent_goals_catalog_limit.clamp(5, 100);
    c.agent_save_keep_recent_steps = c.agent_save_keep_recent_steps.clamp(1, 30);
    c.agent_save_verbatim_recent_steps = c
        .agent_save_verbatim_recent_steps
        .clamp(1, c.agent_save_keep_recent_steps.min(10));
    c.agent_save_min_compact_tokens = c.agent_save_min_compact_tokens.clamp(0, 200_000);
    c.agent_save_min_compact_span_steps = c.agent_save_min_compact_span_steps.clamp(0, 50);
    c.agent_save_max_retained_tail_tokens = c.agent_save_max_retained_tail_tokens.clamp(1_000, 64_000);
    c.persisted_file_changes_max = c.persisted_file_changes_max.clamp(8, 256);
    c.persisted_file_changes_with_diff_max = c
        .persisted_file_changes_with_diff_max
        .clamp(2, c.persisted_file_changes_max.min(64));
    c.persisted_file_change_diff_chars = c.persisted_file_change_diff_chars.clamp(500, 32_000);
    c.journal_tool_output_preview_chars = c.journal_tool_output_preview_chars.clamp(256, 16_384);
    c.semantic_compaction_max_attempts = c.semantic_compaction_max_attempts.clamp(1, 5);
    c.compaction_transcript_max_chars = c.compaction_transcript_max_chars.clamp(4_000, 131_072);
    c.compaction_journal_entries_scan_max = c.compaction_journal_entries_scan_max.clamp(20, 1_000);
    c.intake_first_response_timeout_ms = c.intake_first_response_timeout_ms.clamp(2_000, 120_000);
    c.cloned_execution_messages_max = c.cloned_execution_messages_max.clamp(4, 100);
    c.prompt_section_overrides.retain(|k, _| !k.trim().is_empty());
    c.prompt_section_overrides = std::mem::take(&mut c.prompt_section_overrides)
        .into_iter()
        .take(32)
        .map(|(k, v)| (k, v.chars().take(16_384).collect()))
        .collect();

    let t = &mut raw.turn_loop;
    t.anti_spin_window_ms = t.anti_spin_window_ms.clamp(10_000, 600_000);
    t.anti_spin_max_starts = t.anti_spin_max_starts.clamp(3, 30);
    t.max_empty_response_retries = t.max_empty_response_retries.clamp(1, 10);
    t.max_transient_retries = t.max_transient_retries.clamp(1, 20);
    t.transient_retries_before_failover = t
        .transient_retries_before_failover
        .clamp(1, t.max_transient_retries);
    t.max_consecutive_tool_failures = t.max_consecutive_tool_failures.clamp(2, 10);
    t.min_fitted_output_tokens = t.min_fitted_output_tokens.clamp(256, 8_192);
    t.output_cap_safety_margin_tokens = t.output_cap_safety_margin_tokens.clamp(256, 16_384);
    t.role_step_reminder_threshold = t.role_step_reminder_threshold.clamp(3, 50);
    t.repeat_tool_gentle_threshold = t.repeat_tool_gentle_threshold.clamp(2, 19);
    t.repeat_tool_detailed_threshold = t
        .repeat_tool_detailed_threshold
        .clamp(t.repeat_tool_gentle_threshold.saturating_add(1), 20);
    t.worker_readonly_gentle_threshold = t.worker_readonly_gentle_threshold.clamp(5, 49);
    t.worker_readonly_detailed_threshold = t
        .worker_readonly_detailed_threshold
        .clamp(t.worker_readonly_gentle_threshold.saturating_add(1), 50);
    t.notification_coalesce_window_ms = t.notification_coalesce_window_ms.clamp(0, 600_000);
    t.max_live_implicit_sessions_per_project = t.max_live_implicit_sessions_per_project.clamp(1, 64);
    t.sse_reasoning_flush_ms = t.sse_reasoning_flush_ms.clamp(30, 1_000);
    t.error_storm_max_keys = t.error_storm_max_keys.clamp(32, 4_096);
    t.error_storm_breaker_streak = t.error_storm_breaker_streak.clamp(3, 30);
    t.error_storm_heartbeat_ms = t.error_storm_heartbeat_ms.clamp(5_000, 600_000);

    let p = &mut raw.plugin_host;
    p.observation_window_ms = p.observation_window_ms.clamp(10_000, 3_600_000);
    p.observing_failure_threshold = p.observing_failure_threshold.clamp(1, 50);
    p.healthy_version_retention = p.healthy_version_retention.clamp(1, 20);
    p.default_drain_timeout_ms = p.default_drain_timeout_ms.clamp(100, 300_000);
    p.default_health_timeout_ms = p.default_health_timeout_ms.clamp(100, 60_000);
    p.default_rpc_timeout_ms = p.default_rpc_timeout_ms.clamp(1_000, 300_000);
    p.sidecar_shutdown_rpc_timeout_ms = p.sidecar_shutdown_rpc_timeout_ms.clamp(50, 10_000);
    p.sidecar_uds_poll_interval_ms = p.sidecar_uds_poll_interval_ms.clamp(5, 500);
    p.wasm_operator_fuel_limit = p.wasm_operator_fuel_limit.clamp(10_000, 100_000_000);
    p.wasm_max_io_bytes = p.wasm_max_io_bytes.clamp(4_096, 16_777_216);
    p.rehearsal_latency_sample_cap = p.rehearsal_latency_sample_cap.clamp(32, 10_000);
    p.upgrade_target_category_overrides.retain(|k, v| {
        !k.trim().is_empty() && ALLOWED_UPGRADE_OVERRIDE_CATEGORIES.contains(&v.trim())
    });

    let s = &mut raw.storage_and_boot;
    s.auto_archive_after_days = s.auto_archive_after_days.clamp(1, 365);
    s.daily_backup_retention_days = s.daily_backup_retention_days.clamp(1, 90);
    s.debug_log_limit_mb = s.debug_log_limit_mb.clamp(10, 2_048);
    s.compaction_cadence_hours = s.compaction_cadence_hours.clamp(1, 168);
    s.snapshot_cache_capacity = s.snapshot_cache_capacity.clamp(64, 16_384);
    s.seq_cache_capacity = s.seq_cache_capacity.clamp(128, 32_768);
    s.checkpoint_index_batch_size = s.checkpoint_index_batch_size.clamp(10, 500);
    s.startup_storm_window_secs = s.startup_storm_window_secs.clamp(30, 3_600);
    s.startup_storm_threshold = s.startup_storm_threshold.clamp(3, 50);
    s.poison_pill_crash_threshold = s.poison_pill_crash_threshold.clamp(1, 20);
    s.poison_pill_retry_threshold = s.poison_pill_retry_threshold.clamp(1, 50);
    s.graceful_restart_max_wait_ms = s.graceful_restart_max_wait_ms.clamp(100, 60_000);

    raw
}

/// Fail-Closed strict validation for HTTP/API writes to `BedrockTunables`.
pub fn validate_bedrock_tunables_strict(raw: &BedrockTunables) -> Result<(), Vec<String>> {
    let mut errs = Vec::new();

    let c = &raw.context;
    check_max!(errs, "context.recentQuoteMaxChars", c.recent_quote_max_chars, 64_000);
    check_range!(errs, "context.summaryToolResultThresholdChars", c.summary_tool_result_threshold_chars, 512, 16_384);
    check_range!(errs, "context.summaryToolResultHeadChars", c.summary_tool_result_head_chars, 256, 12_288);
    check_range!(errs, "context.summaryToolResultTailChars", c.summary_tool_result_tail_chars, 128, 4_096);
    when(
        c.summary_tool_result_head_chars.saturating_add(c.summary_tool_result_tail_chars)
            > c.summary_tool_result_threshold_chars,
        || {
            errs.push(format!(
                "context.summaryToolResultHeadChars({}) + TailChars({}) must be <= ThresholdChars({})",
                c.summary_tool_result_head_chars,
                c.summary_tool_result_tail_chars,
                c.summary_tool_result_threshold_chars
            ));
        },
    );
    check_range!(errs, "context.maxSummaryOmissions", c.max_summary_omissions, 1, 8);
    check_range!(errs, "context.maxReadImageBytes", c.max_read_image_bytes, 1_048_576, 52_428_800);
    check_range!(errs, "context.toolFoldKeepRecent", c.tool_fold_keep_recent, 1, 20);
    check_range!(errs, "context.toolFoldSingleMinChars", c.tool_fold_single_min_chars, 256, 16_384);
    check_range!(errs, "context.toolFoldBatchTriggerChars", c.tool_fold_batch_trigger_chars, 4_000, 200_000);
    check_range!(errs, "context.toolFoldPreviewMaxChars", c.tool_fold_preview_max_chars, 64, 2_000);
    check_max!(errs, "context.toolFoldCacheBlockAlignTokens", c.tool_fold_cache_block_align_tokens, 65_536);
    check_max!(errs, "context.toolFoldMinContextTokens", c.tool_fold_min_context_tokens, 200_000);
    check_range!(errs, "context.toolOutputInlineDefaultChars", c.tool_output_inline_default_chars, 2_000, 64_000);
    check_range!(errs, "context.toolOutputInlineHighNoiseChars", c.tool_output_inline_high_noise_chars, 2_000, 64_000);
    when(
        c.tool_output_inline_high_noise_chars > c.tool_output_inline_default_chars,
        || {
            errs.push(
                "context.toolOutputInlineHighNoiseChars must be <= toolOutputInlineDefaultChars"
                    .into(),
            );
        },
    );
    check_range!(errs, "context.contextWatermarkSuggestOffsetPercent", c.context_watermark_suggest_offset_percent, 10, 50);
    check_range!(errs, "context.contextWatermarkUrgentOffsetPercent", c.context_watermark_urgent_offset_percent, 5, 45);
    when(
        c.context_watermark_urgent_offset_percent >= c.context_watermark_suggest_offset_percent,
        || {
            errs.push(format!(
                "context.contextWatermarkUrgentOffsetPercent({}) must be < SuggestOffsetPercent({})",
                c.context_watermark_urgent_offset_percent,
                c.context_watermark_suggest_offset_percent
            ));
        },
    );
    check_range!(
        errs,
        "context.liveContextRetainWatermarkPercent",
        c.live_context_retain_watermark_percent,
        15,
        85
    );
    check_range!(errs, "context.outputReserveTokens", c.output_reserve_tokens, 1_024, 65_536);
    check_range!(errs, "context.recentInputsCap", c.recent_inputs_cap, 2, 64);
    check_range!(errs, "context.diagnosisAnomalyCap", c.diagnosis_anomaly_cap, 2, 50);
    check_range!(errs, "context.diagnosisRunnableCap", c.diagnosis_runnable_cap, 2, 50);
    check_range!(errs, "context.rotationShortSummaryChars", c.rotation_short_summary_chars, 80, 1_000);
    check_range!(errs, "context.historyRecent", c.history_recent, 2, 50);
    check_range!(errs, "context.historyDetailChars", c.history_detail_chars, 256, 8_192);
    check_range!(errs, "context.historyTitleChars", c.history_title_chars, 20, 160);
    check_range!(errs, "context.historySummaryChars", c.history_summary_chars, 80, 1_024);
    check_range!(errs, "context.inboxLimit", c.inbox_limit, 2, 64);
    check_range!(errs, "context.intakeRecent", c.intake_recent, 1, 32);
    check_range!(errs, "context.intakeTasks", c.intake_tasks, 2, 64);
    check_range!(errs, "context.abandonedBranchesCap", c.abandoned_branches_cap, 2, 50);
    check_max!(errs, "context.thinkingBudgetLow", c.thinking_budget_low, 65_536);
    check_max!(errs, "context.thinkingBudgetMedium", c.thinking_budget_medium, 65_536);
    check_max!(errs, "context.thinkingBudgetHigh", c.thinking_budget_high, 131_072);
    check_max!(errs, "context.thinkingBudgetMax", c.thinking_budget_max, 131_072);
    check_range!(errs, "context.traceToolOutputInlineChars", c.trace_tool_output_inline_chars, 8_192, 262_144);
    check_range!(errs, "context.checkpointDetailInlineChars", c.checkpoint_detail_inline_chars, 4_000, 131_072);
    check_range!(errs, "context.checkpointKeyFactsMax", c.checkpoint_key_facts_max, 16, 512);
    check_range!(errs, "context.checkpointArtifactsMax", c.checkpoint_artifacts_max, 16, 256);
    check_range!(errs, "context.checkpointLookupHistoryMax", c.checkpoint_lookup_history_max, 16, 256);
    check_range!(errs, "context.fallbackKeyFactMaxChars", c.fallback_key_fact_max_chars, 120, 2_000);
    check_range!(errs, "context.promptNextGoalMaxChars", c.prompt_next_goal_max_chars, 600, 16_000);
    check_range!(errs, "context.parentHandoffDigestMaxChars", c.parent_handoff_digest_max_chars, 600, 12_000);
    check_range!(errs, "context.recentGoalsCatalogLimit", c.recent_goals_catalog_limit, 5, 100);
    check_range!(errs, "context.agentSaveKeepRecentSteps", c.agent_save_keep_recent_steps, 1, 30);
    check_range!(errs, "context.agentSaveVerbatimRecentSteps", c.agent_save_verbatim_recent_steps, 1, 10);
    when(
        c.agent_save_verbatim_recent_steps > c.agent_save_keep_recent_steps,
        || {
            errs.push(format!(
                "context.agentSaveVerbatimRecentSteps({}) must be <= agentSaveKeepRecentSteps({})",
                c.agent_save_verbatim_recent_steps, c.agent_save_keep_recent_steps
            ));
        },
    );
    check_max!(errs, "context.agentSaveMinCompactTokens", c.agent_save_min_compact_tokens, 200_000);
    check_max!(errs, "context.agentSaveMinCompactSpanSteps", c.agent_save_min_compact_span_steps, 50);
    check_range!(errs, "context.agentSaveMaxRetainedTailTokens", c.agent_save_max_retained_tail_tokens, 1_000, 64_000);
    check_range!(errs, "context.persistedFileChangesMax", c.persisted_file_changes_max, 8, 256);
    check_range!(errs, "context.persistedFileChangesWithDiffMax", c.persisted_file_changes_with_diff_max, 2, 64);
    when(
        c.persisted_file_changes_with_diff_max > c.persisted_file_changes_max,
        || {
            errs.push(format!(
                "context.persistedFileChangesWithDiffMax({}) must be <= persistedFileChangesMax({})",
                c.persisted_file_changes_with_diff_max, c.persisted_file_changes_max
            ));
        },
    );
    check_range!(errs, "context.persistedFileChangeDiffChars", c.persisted_file_change_diff_chars, 500, 32_000);
    check_range!(errs, "context.journalToolOutputPreviewChars", c.journal_tool_output_preview_chars, 256, 16_384);
    check_range!(errs, "context.semanticCompactionMaxAttempts", c.semantic_compaction_max_attempts, 1, 5);
    check_range!(errs, "context.compactionTranscriptMaxChars", c.compaction_transcript_max_chars, 4_000, 131_072);
    check_range!(errs, "context.compactionJournalEntriesScanMax", c.compaction_journal_entries_scan_max, 20, 1_000);
    check_range!(errs, "context.intakeFirstResponseTimeoutMs", c.intake_first_response_timeout_ms, 2_000, 120_000);
    check_range!(errs, "context.clonedExecutionMessagesMax", c.cloned_execution_messages_max, 4, 100);
    when(c.prompt_section_overrides.len() > 32, || {
        errs.push(format!(
            "context.promptSectionOverrides has {} entries; max is 32",
            c.prompt_section_overrides.len()
        ));
    });
    for (k, v) in &c.prompt_section_overrides {
        when(k.trim().is_empty(), || {
            errs.push("context.promptSectionOverrides contains empty section key".into());
        });
        when(v.chars().count() > 16_384, || {
            errs.push(format!(
                "context.promptSectionOverrides['{}'] exceeds 16384 chars",
                k
            ));
        });
    }

    let t = &raw.turn_loop;
    check_range!(errs, "turnLoop.antiSpinWindowMs", t.anti_spin_window_ms, 10_000, 600_000);
    check_range!(errs, "turnLoop.antiSpinMaxStarts", t.anti_spin_max_starts, 3, 30);
    check_range!(errs, "turnLoop.maxEmptyResponseRetries", t.max_empty_response_retries, 1, 10);
    check_range!(errs, "turnLoop.maxTransientRetries", t.max_transient_retries, 1, 20);
    check_range!(errs, "turnLoop.transientRetriesBeforeFailover", t.transient_retries_before_failover, 1, 20);
    when(t.transient_retries_before_failover > t.max_transient_retries, || {
        errs.push(format!(
            "turnLoop.transientRetriesBeforeFailover({}) must be <= maxTransientRetries({})",
            t.transient_retries_before_failover, t.max_transient_retries
        ));
    });
    check_range!(errs, "turnLoop.maxConsecutiveToolFailures", t.max_consecutive_tool_failures, 2, 10);
    check_range!(errs, "turnLoop.minFittedOutputTokens", t.min_fitted_output_tokens, 256, 8_192);
    check_range!(errs, "turnLoop.outputCapSafetyMarginTokens", t.output_cap_safety_margin_tokens, 256, 16_384);
    check_range!(errs, "turnLoop.roleStepReminderThreshold", t.role_step_reminder_threshold, 3, 50);
    check_range!(errs, "turnLoop.repeatToolGentleThreshold", t.repeat_tool_gentle_threshold, 2, 19);
    check_range!(errs, "turnLoop.repeatToolDetailedThreshold", t.repeat_tool_detailed_threshold, 3, 20);
    when(t.repeat_tool_gentle_threshold >= t.repeat_tool_detailed_threshold, || {
        errs.push("turnLoop.repeatToolGentleThreshold must be < repeatToolDetailedThreshold".into());
    });
    check_range!(errs, "turnLoop.workerReadonlyGentleThreshold", t.worker_readonly_gentle_threshold, 5, 49);
    check_range!(errs, "turnLoop.workerReadonlyDetailedThreshold", t.worker_readonly_detailed_threshold, 6, 50);
    when(t.worker_readonly_gentle_threshold >= t.worker_readonly_detailed_threshold, || {
        errs.push("turnLoop.workerReadonlyGentleThreshold must be < workerReadonlyDetailedThreshold".into());
    });
    check_max!(errs, "turnLoop.notificationCoalesceWindowMs", t.notification_coalesce_window_ms, 600_000);
    check_range!(errs, "turnLoop.maxLiveImplicitSessionsPerProject", t.max_live_implicit_sessions_per_project, 1, 64);
    check_range!(errs, "turnLoop.sseReasoningFlushMs", t.sse_reasoning_flush_ms, 30, 1_000);
    check_range!(errs, "turnLoop.errorStormMaxKeys", t.error_storm_max_keys, 32, 4_096);
    check_range!(errs, "turnLoop.errorStormBreakerStreak", t.error_storm_breaker_streak, 3, 30);
    check_range!(errs, "turnLoop.errorStormHeartbeatMs", t.error_storm_heartbeat_ms, 5_000, 600_000);

    let p = &raw.plugin_host;
    check_range!(errs, "pluginHost.observationWindowMs", p.observation_window_ms, 10_000, 3_600_000);
    check_range!(errs, "pluginHost.observingFailureThreshold", p.observing_failure_threshold, 1, 50);
    check_range!(errs, "pluginHost.healthyVersionRetention", p.healthy_version_retention, 1, 20);
    check_range!(errs, "pluginHost.defaultDrainTimeoutMs", p.default_drain_timeout_ms, 100, 300_000);
    check_range!(errs, "pluginHost.defaultHealthTimeoutMs", p.default_health_timeout_ms, 100, 60_000);
    check_range!(errs, "pluginHost.defaultRpcTimeoutMs", p.default_rpc_timeout_ms, 1_000, 300_000);
    check_range!(errs, "pluginHost.sidecarShutdownRpcTimeoutMs", p.sidecar_shutdown_rpc_timeout_ms, 50, 10_000);
    check_range!(errs, "pluginHost.sidecarUdsPollIntervalMs", p.sidecar_uds_poll_interval_ms, 5, 500);
    check_range!(errs, "pluginHost.wasmOperatorFuelLimit", p.wasm_operator_fuel_limit, 10_000, 100_000_000);
    check_range!(errs, "pluginHost.wasmMaxIoBytes", p.wasm_max_io_bytes, 4_096, 16_777_216);
    check_range!(errs, "pluginHost.rehearsalLatencySampleCap", p.rehearsal_latency_sample_cap, 32, 10_000);
    for (k, v) in &p.upgrade_target_category_overrides {
        when(k.trim().is_empty(), || {
            errs.push("pluginHost.upgradeTargetCategoryOverrides contains empty target key".into());
        });
        when(!ALLOWED_UPGRADE_OVERRIDE_CATEGORIES.contains(&v.trim()), || {
            errs.push(format!(
                "pluginHost.upgradeTargetCategoryOverrides['{}']='{}' invalid; expected one of {:?}",
                k, v, ALLOWED_UPGRADE_OVERRIDE_CATEGORIES
            ));
        });
    }

    let s = &raw.storage_and_boot;
    check_range!(errs, "storageAndBoot.autoArchiveAfterDays", s.auto_archive_after_days, 1, 365);
    check_range!(errs, "storageAndBoot.dailyBackupRetentionDays", s.daily_backup_retention_days, 1, 90);
    check_range!(errs, "storageAndBoot.debugLogLimitMb", s.debug_log_limit_mb, 10, 2_048);
    check_range!(errs, "storageAndBoot.compactionCadenceHours", s.compaction_cadence_hours, 1, 168);
    check_range!(errs, "storageAndBoot.snapshotCacheCapacity", s.snapshot_cache_capacity, 64, 16_384);
    check_range!(errs, "storageAndBoot.seqCacheCapacity", s.seq_cache_capacity, 128, 32_768);
    check_range!(errs, "storageAndBoot.checkpointIndexBatchSize", s.checkpoint_index_batch_size, 10, 500);
    check_range!(errs, "storageAndBoot.startupStormWindowSecs", s.startup_storm_window_secs, 30, 3_600);
    check_range!(errs, "storageAndBoot.startupStormThreshold", s.startup_storm_threshold, 3, 50);
    check_range!(errs, "storageAndBoot.poisonPillCrashThreshold", s.poison_pill_crash_threshold, 1, 20);
    check_range!(errs, "storageAndBoot.poisonPillRetryThreshold", s.poison_pill_retry_threshold, 1, 50);
    check_range!(errs, "storageAndBoot.gracefulRestartMaxWaitMs", s.graceful_restart_max_wait_ms, 100, 60_000);

    mux2_lazy(errs.is_empty(), || Ok(()), || Err(errs))
}

/// Computes `(suggest_percent, urgent_percent)` strictly below `auto_rotate_percent`.
pub fn compute_relative_context_watermarks(
    auto_rotate_percent: u8,
    suggest_offset: u8,
    urgent_offset: u8,
) -> (u8, u8) {
    let rotate = auto_rotate_percent.clamp(20, 98);
    let urgent = rotate.saturating_sub(urgent_offset.max(1)).clamp(15, rotate.saturating_sub(1));
    let suggest = rotate
        .saturating_sub(suggest_offset.max(urgent_offset.saturating_add(1)))
        .clamp(10, urgent.saturating_sub(1));
    (suggest, urgent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_pass_strict_validation() {
        let defaults = BedrockTunables::default();
        assert!(validate_bedrock_tunables_strict(&defaults).is_ok());
        assert_eq!(clamp_bedrock_tunables(defaults.clone()), defaults);
    }

    #[test]
    fn strict_validation_rejects_bad_ranges_and_cross_field_invariants() {
        let mut t = BedrockTunables::default();
        t.context.summary_tool_result_head_chars = 2_000;
        t.context.summary_tool_result_tail_chars = 500;
        t.context.context_watermark_urgent_offset_percent = 30;
        t.context.context_watermark_suggest_offset_percent = 30;
        t.turn_loop.transient_retries_before_failover = 15;
        t.turn_loop.max_transient_retries = 10;
        t.plugin_host
            .upgrade_target_category_overrides
            .insert("my-mod".into(), "bogus".into());
        let errs = validate_bedrock_tunables_strict(&t).expect_err("must fail");
        assert!(errs.iter().any(|e| e.contains("HeadChars")));
        assert!(errs.iter().any(|e| e.contains("UrgentOffsetPercent")));
        assert!(errs.iter().any(|e| e.contains("transientRetriesBeforeFailover")));
        assert!(errs.iter().any(|e| e.contains("upgradeTargetCategoryOverrides")));
    }

    #[test]
    fn clamping_repairs_extreme_legacy_values() {
        let mut t = BedrockTunables::default();
        t.context.tool_fold_keep_recent = 0;
        t.plugin_host.healthy_version_retention = 999;
        t.storage_and_boot.auto_archive_after_days = 0;
        t.plugin_host
            .upgrade_target_category_overrides
            .insert("bad".into(), "invalid".into());
        let fixed = clamp_bedrock_tunables(t);
        assert_eq!(fixed.context.tool_fold_keep_recent, 1);
        assert_eq!(fixed.plugin_host.healthy_version_retention, 20);
        assert_eq!(fixed.storage_and_boot.auto_archive_after_days, 1);
        assert!(fixed.plugin_host.upgrade_target_category_overrides.is_empty());
        assert!(validate_bedrock_tunables_strict(&fixed).is_ok());
    }

    #[test]
    fn new_context_tunables_validate_and_clamp_cross_field_bounds() {
        let mut t = BedrockTunables::default();
        t.context.agent_save_keep_recent_steps = 2;
        t.context.agent_save_verbatim_recent_steps = 5;
        t.context.persisted_file_changes_max = 10;
        t.context.persisted_file_changes_with_diff_max = 12;
        t.context.semantic_compaction_max_attempts = 0;
        t.context.intake_first_response_timeout_ms = 500;
        t.context.cloned_execution_messages_max = 1;
        let errs = validate_bedrock_tunables_strict(&t).expect_err("must reject invalid bounds");
        assert!(errs.iter().any(|e| e.contains("agentSaveVerbatimRecentSteps")));
        assert!(errs.iter().any(|e| e.contains("persistedFileChangesWithDiffMax")));
        assert!(errs.iter().any(|e| e.contains("semanticCompactionMaxAttempts")));
        assert!(errs.iter().any(|e| e.contains("intakeFirstResponseTimeoutMs")));
        assert!(errs.iter().any(|e| e.contains("clonedExecutionMessagesMax")));

        let fixed = clamp_bedrock_tunables(t);
        assert_eq!(fixed.context.agent_save_verbatim_recent_steps, 2);
        assert_eq!(fixed.context.persisted_file_changes_with_diff_max, 10);
        assert_eq!(fixed.context.semantic_compaction_max_attempts, 1);
        assert_eq!(fixed.context.intake_first_response_timeout_ms, 2_000);
        assert_eq!(fixed.context.cloned_execution_messages_max, 4);
        assert!(validate_bedrock_tunables_strict(&fixed).is_ok());
    }

    #[test]
    fn relative_context_watermarks_scale_with_auto_rotate_percent() {
        assert_eq!(compute_relative_context_watermarks(75, 30, 13), (45, 62));
        assert_eq!(compute_relative_context_watermarks(60, 30, 13), (30, 47));
        assert_eq!(compute_relative_context_watermarks(90, 30, 13), (60, 77));
        let (s, u) = compute_relative_context_watermarks(50, 30, 13);
        assert!(s < u && u < 50);
    }
}
