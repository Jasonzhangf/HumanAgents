//! Hot-reloadable `BedrockTunables` and pre-encoded `SseFrame` / `SseReplayRing`
//! wire-compatible with `crates/ha-types/src/{bedrock_tunables.rs,sse_frame.rs}`.

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

/// Maximum number of recent frames retained for `Last-Event-ID` / `sinceSeq` catch-up.
pub const SSE_REPLAY_RING_CAPACITY: usize = 2_048;

/// Maximum cumulative encoded byte size retained by `SseReplayRing` before evicting oldest frames.
pub const SSE_REPLAY_RING_MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    pub tool_fold_cache_block_align_tokens: usize,
    pub tool_fold_min_context_tokens: usize,
    pub tool_output_inline_default_chars: usize,
    pub tool_output_inline_high_noise_chars: usize,
    pub context_watermark_suggest_offset_percent: u8,
    pub context_watermark_urgent_offset_percent: u8,
    pub live_context_retain_watermark_percent: u8,
    pub output_reserve_tokens: usize,
    #[serde(default)]
    pub prompt_section_overrides: BTreeMap<String, String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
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
            prompt_section_overrides: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    pub notification_coalesce_window_ms: u64,
    pub max_live_implicit_sessions_per_project: usize,
    pub sse_reasoning_flush_ms: u64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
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
            notification_coalesce_window_ms: 60_000,
            max_live_implicit_sessions_per_project: 8,
            sse_reasoning_flush_ms: 120,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    #[serde(default)]
    pub upgrade_target_category_overrides: BTreeMap<String, String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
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
            upgrade_target_category_overrides: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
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
            startup_storm_threshold: 3,
            poison_pill_crash_threshold: 3,
            poison_pill_retry_threshold: 10,
            graceful_restart_max_wait_ms: 15_000,
            extra: BTreeMap::new(),
        }
    }
}

/// Unified hot-reloadable configuration surface for the Zero-Logic Kernel.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BedrockTunables {
    pub context: ContextTunables,
    pub turn_loop: TurnLoopTunables,
    pub plugin_host: PluginHostTunables,
    pub storage_and_boot: StorageBootTunables,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Read-only passive health snapshot of the kernel.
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
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Optional routing scope carried on an SSE frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EventScope {
    pub project_id: Option<Arc<str>>,
    pub agent_key: Option<Arc<str>>,
}

impl EventScope {
    pub fn from_project_agent(project_id: Option<&str>, agent_key: Option<&str>) -> Self {
        Self {
            project_id: project_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(Arc::<str>::from),
            agent_key: agent_key
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(Arc::<str>::from),
        }
    }
}

/// Pre-encoded immutable SSE frame (`{"seq":N,"kind":"...","data":...}`).
#[derive(Clone, Debug)]
pub struct SseFrame {
    pub seq: u64,
    pub kind: &'static str,
    pub project_id: Option<Arc<str>>,
    pub agent_key: Option<Arc<str>>,
    pub json_bytes: Bytes,
}

#[derive(Serialize)]
struct FrameEnvelope<'a, T: Serialize> {
    seq: u64,
    kind: &'a str,
    data: &'a T,
}

impl SseFrame {
    pub fn encode<T: Serialize>(
        seq: u64,
        kind: &'static str,
        scope: EventScope,
        payload: &T,
    ) -> Result<Self, serde_json::Error> {
        let mut bytes = Vec::with_capacity(256);
        serde_json::to_writer(
            &mut bytes,
            &FrameEnvelope {
                seq,
                kind,
                data: payload,
            },
        )?;
        Ok(Self {
            seq,
            kind,
            project_id: scope.project_id,
            agent_key: scope.agent_key,
            json_bytes: Bytes::from(bytes),
        })
    }

    pub fn data_value(&self) -> Option<Value> {
        serde_json::from_slice::<Value>(&self.json_bytes)
            .ok()
            .and_then(|mut frame| frame.get_mut("data").map(Value::take))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SseReplayGap {
    pub requested_since: u64,
    pub oldest_retained: u64,
    pub latest_seq: u64,
}

#[derive(Clone, Debug)]
pub enum SseReplayOutcome {
    Replay { frames: Vec<SseFrame>, latest_seq: u64 },
    Gap(SseReplayGap),
}

#[derive(Debug)]
pub struct SseReplayRing {
    cap: usize,
    max_bytes: usize,
    total_bytes: usize,
    next_seq: u64,
    frames: VecDeque<SseFrame>,
}

impl SseReplayRing {
    pub fn new(cap: usize) -> Self {
        Self::with_limits(cap, SSE_REPLAY_RING_MAX_BYTES)
    }

    pub fn with_limits(cap: usize, max_bytes: usize) -> Self {
        Self {
            cap: cap.max(1),
            max_bytes: max_bytes.max(1),
            total_bytes: 0,
            next_seq: 0,
            frames: VecDeque::new(),
        }
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn latest_seq(&self) -> u64 {
        self.next_seq
    }

    pub fn allocate_seq(&mut self) -> u64 {
        self.next_seq = self.next_seq.saturating_add(1);
        self.next_seq
    }

    /// Append a frame and evict oldest frames when count or byte budget is exceeded,
    /// always retaining at least the newest single frame.
    pub fn push(&mut self, frame: SseFrame) {
        self.total_bytes = self.total_bytes.saturating_add(frame.json_bytes.len());
        self.frames.push_back(frame);
        while self.frames.len() > self.cap
            || (self.total_bytes > self.max_bytes && self.frames.len() > 1)
        {
            if let Some(evicted) = self.frames.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.json_bytes.len());
            }
        }
    }

    pub fn replay_since(&self, since_seq: u64) -> SseReplayOutcome {
        let latest_seq = self.latest_seq();
        if since_seq == latest_seq {
            return SseReplayOutcome::Replay {
                frames: Vec::new(),
                latest_seq,
            };
        }
        if since_seq > latest_seq {
            return SseReplayOutcome::Gap(SseReplayGap {
                requested_since: since_seq,
                oldest_retained: self.frames.front().map(|f| f.seq).unwrap_or(latest_seq),
                latest_seq,
            });
        }
        let oldest_retained = self.frames.front().map(|f| f.seq);
        let covered = oldest_retained.is_none_or(|oldest| since_seq.saturating_add(1) >= oldest);
        if !covered {
            return SseReplayOutcome::Gap(SseReplayGap {
                requested_since: since_seq,
                oldest_retained: oldest_retained.unwrap_or(latest_seq),
                latest_seq,
            });
        }
        let frames = self
            .frames
            .iter()
            .filter(|f| f.seq > since_seq)
            .cloned()
            .collect();
        SseReplayOutcome::Replay { frames, latest_seq }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn replay_ring_enforces_byte_budget_and_retains_at_least_one_frame() {
        let mut ring = SseReplayRing::with_limits(64, 140);
        let payload = "x".repeat(40);
        for idx in 1..=4 {
            let seq = ring.allocate_seq();
            let f = SseFrame::encode(
                seq,
                "evt",
                EventScope::from_project_agent(Some("p1"), Some("p1:explicit")),
                &json!({ "i": idx, "pad": payload }),
            )
            .expect("encode frame");
            ring.push(f);
        }
        assert!(ring.total_bytes() <= 140);
        match ring.replay_since(0) {
            SseReplayOutcome::Gap(gap) => {
                assert!(gap.oldest_retained > 1);
                assert_eq!(gap.latest_seq, 4);
            }
            other => panic!("expected gap after byte-budget eviction, got {other:?}"),
        }

        // Single oversized frame is still retained (len == 1).
        let big_seq = ring.allocate_seq();
        let big = SseFrame::encode(
            big_seq,
            "big",
            EventScope::default(),
            &json!({ "pad": "y".repeat(400) }),
        )
        .expect("encode big frame");
        let big_len = big.json_bytes.len();
        ring.push(big);
        assert_eq!(ring.total_bytes(), big_len);
        match ring.replay_since(4) {
            SseReplayOutcome::Replay { frames, latest_seq } => {
                assert_eq!(latest_seq, 5);
                assert_eq!(frames.len(), 1);
                assert_eq!(frames[0].seq, 5);
            }
            other => panic!("expected newest oversized frame to be retained, got {other:?}"),
        }
    }
}
