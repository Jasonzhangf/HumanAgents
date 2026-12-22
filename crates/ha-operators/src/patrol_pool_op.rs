// @chip:circuit-pure
//! Pure deterministic operators and schema types for the External Patrol Event Pool & Comparator.
//! Zero filesystem or runtime side effects: owns severity parsing, silence clamping, and fingerprinting.

use ha_types::InboxPriority;
use pipeline_runtime::operators::{cmp, logic, mux};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatrolPoolPolicy {
    pub default_patrol_silence_secs: u64,
    pub min_patrol_silence_secs: u64,
    pub max_patrol_silence_secs: u64,
    pub comparator_tick_secs: u64,
    pub max_external_wakeups_per_cycle: usize,
}

// @table:decisions object=PatrolPoolPolicy module=patrol_pool_op
pub const PATROL_POOL_POLICY_TABLE: &[PatrolPoolPolicy] = &[PatrolPoolPolicy {
    default_patrol_silence_secs: 3600,
    min_patrol_silence_secs: 300,
    max_patrol_silence_secs: 7 * 24 * 3600,
    comparator_tick_secs: 60,
    max_external_wakeups_per_cycle: 3,
}];

pub const DEFAULT_PATROL_SILENCE_SECS: u64 =
    PATROL_POOL_POLICY_TABLE[0].default_patrol_silence_secs;
pub const MIN_PATROL_SILENCE_SECS: u64 = PATROL_POOL_POLICY_TABLE[0].min_patrol_silence_secs;
pub const MAX_PATROL_SILENCE_SECS: u64 = PATROL_POOL_POLICY_TABLE[0].max_patrol_silence_secs;
pub const COMPARATOR_TICK_SECS: u64 = PATROL_POOL_POLICY_TABLE[0].comparator_tick_secs;
pub const MAX_EXTERNAL_WAKEUPS_PER_CYCLE: usize =
    PATROL_POOL_POLICY_TABLE[0].max_external_wakeups_per_cycle;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolSourceConfig {
    pub source_id: String,
    pub project_id: String,
    #[serde(default)]
    pub target_agent_key: String,
    /// Pre-shared token required in `X-Patrol-Token` for external event ingestion.
    pub token: String,
    /// Mandatory post-wakeup silence duration in seconds (default 3600s, hard floor 300s).
    #[serde(default = "default_silence_secs")]
    pub silence_secs: u64,
    /// Minimum priority allowed to wake/deliver when the target agent is busy (default P0).
    #[serde(default = "default_busy_priority")]
    pub min_priority_when_busy: InboxPriority,
    /// Minimum priority allowed to actively wake when the target agent is idle (default P1).
    #[serde(default = "default_idle_priority")]
    pub min_priority_when_idle: InboxPriority,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub updated_at: String,
}

fn default_silence_secs() -> u64 {
    DEFAULT_PATROL_SILENCE_SECS
}
fn default_busy_priority() -> InboxPriority {
    InboxPriority::P0
}
fn default_idle_priority() -> InboxPriority {
    InboxPriority::P1
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolEventIngestPayload {
    pub source_id: String,
    #[serde(default)]
    pub dedup_key: Option<String>,
    /// `"alert"` (default) or `"ok"` (clears active alert state without waking).
    #[serde(default)]
    pub status: Option<String>,
    /// `"P0"` | `"P1"` | `"P2"` | `"P3"` (default `"P2"`).
    #[serde(default)]
    pub severity: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub fingerprint: Option<String>,
    #[serde(default)]
    pub metrics: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolPoolEvent {
    pub key: String,
    pub source_id: String,
    pub dedup_key: String,
    pub status: String,
    pub severity: InboxPriority,
    pub summary: String,
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<Value>,
    pub occurrence_count: u64,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_evaluated_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_dispatched_at: Option<i64>,
    #[serde(default)]
    pub pending_evaluation: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolSilenceEntry {
    pub source_id: String,
    pub last_wakeup_at: i64,
    pub silent_until: i64,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub updated_by: String,
}

pub fn parse_severity(raw: Option<&str>) -> InboxPriority {
    let normalized = raw.map(|s| s.trim().to_ascii_uppercase());
    let s = normalized.as_deref();
    let p0 = logic::or3(
        cmp::eq(s, Some("P0")),
        cmp::eq(s, Some("CRITICAL")),
        cmp::eq(s, Some("S0")),
    );
    let p1 = logic::or3(
        cmp::eq(s, Some("P1")),
        cmp::eq(s, Some("HIGH")),
        cmp::eq(s, Some("S1")),
    );
    let p3 = logic::or3(
        cmp::eq(s, Some("P3")),
        cmp::eq(s, Some("LOW")),
        cmp::eq(s, Some("S3")),
    );
    mux::mux2(
        p0,
        InboxPriority::P0,
        mux::mux2(
            p1,
            InboxPriority::P1,
            mux::mux2(p3, InboxPriority::P3, InboxPriority::P2),
        ),
    )
}

pub fn clamp_silence_secs(raw: u64) -> u64 {
    raw.clamp(MIN_PATROL_SILENCE_SECS, MAX_PATROL_SILENCE_SECS)
}

pub fn normalize_patrol_dedup_key(raw: Option<&str>) -> String {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default")
        .to_string()
}

pub fn normalize_patrol_pool_key(source_id: &str, dedup_key: Option<&str>) -> String {
    format!(
        "{}:{}",
        source_id.trim(),
        normalize_patrol_dedup_key(dedup_key)
    )
}

pub fn compute_fingerprint(
    status: &str,
    severity: InboxPriority,
    summary: &str,
    explicit: Option<&str>,
) -> String {
    explicit
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let norm_summary: String = summary
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(240)
                .collect();
            format!("{}:{:?}:{}", status, severity, norm_summary)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn severity_clamping_and_fingerprint_are_deterministic() {
        assert_eq!(parse_severity(Some("critical")), InboxPriority::P0);
        assert_eq!(parse_severity(Some("high")), InboxPriority::P1);
        assert_eq!(parse_severity(Some("low")), InboxPriority::P3);
        assert_eq!(parse_severity(None), InboxPriority::P2);
        assert_eq!(clamp_silence_secs(10), MIN_PATROL_SILENCE_SECS);
        assert_eq!(clamp_silence_secs(999_999_999), MAX_PATROL_SILENCE_SECS);
        assert_eq!(
            compute_fingerprint("alert", InboxPriority::P1, "  disk   full  ", None),
            "alert:P1:disk full"
        );
        assert_eq!(
            compute_fingerprint("alert", InboxPriority::P1, "ignored", Some("fp-1")),
            "fp-1"
        );
    }
}
