//! Zero-IO pure policy tables and wire schemas for Dual-Runtime Immortal Guardian.
//!
//! Covers canary parallelism selection (memory-adaptive serial mode on low-RAM nodes),
//! per-request versioned dispatch routing (`X-HA-Runtime-Target`), Commit-Confirmed
//! probation adjudication, and deterministic fallback chains (`Committed -> LKG -> Bedrock`).

use pipeline_runtime::flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT};
use serde::{Deserialize, Serialize};

/// Canonical runtime slot managed by Guardian.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardianSlot {
    Active,
    Candidate,
    Bedrock,
    Lkg,
}

impl GuardianSlot {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Candidate => "candidate",
            Self::Bedrock => "bedrock",
            Self::Lkg => "lkg",
        }
    }
}

/// Target resolved for an inbound HTTP/SSE request on Guardian's public listener (`:10086`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardianTargetRoute {
    GuardianLocal,
    Active,
    Candidate,
    Bedrock,
    NamedRelease(String),
}

/// Whether Phase A sandbox canary runs concurrently with Active or serially to prevent OOM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardianCanaryMode {
    Parallel,
    Serial,
}

/// Pure threshold rule row for [`GUARDIAN_CANARY_MODE_TABLE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardianCanaryModeRule {
    pub min_avail_mem_mb: u64,
    pub max_avail_mem_mb: Option<u64>,
    pub mode: GuardianCanaryMode,
}

pub const GUARDIAN_SERIAL_CANARY_THRESHOLD_MB: u64 = 512;

// @table:decisions object=GuardianCanaryMode module=guardian_op
pub const GUARDIAN_CANARY_MODE_TABLE: &[GuardianCanaryModeRule] = &[
    GuardianCanaryModeRule {
        min_avail_mem_mb: 0,
        max_avail_mem_mb: Some(GUARDIAN_SERIAL_CANARY_THRESHOLD_MB - 1),
        mode: GuardianCanaryMode::Serial,
    },
    GuardianCanaryModeRule {
        min_avail_mem_mb: GUARDIAN_SERIAL_CANARY_THRESHOLD_MB,
        max_avail_mem_mb: None,
        mode: GuardianCanaryMode::Parallel,
    },
];

/// Selects `Serial` canary mode when host available memory is strictly below 512 MiB.
pub fn resolve_guardian_canary_mode(avail_mem_mb: u64) -> GuardianCanaryMode {
    appsdk_table_engine::find_rule(GUARDIAN_CANARY_MODE_TABLE, |r| {
        avail_mem_mb >= r.min_avail_mem_mb
            && r.max_avail_mem_mb.is_none_or(|max| avail_mem_mb <= max)
    })
    .expect("GUARDIAN_CANARY_MODE_TABLE must be conflict-free")
    .map(|r| r.mode)
    .unwrap_or(GuardianCanaryMode::Serial)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderRouteKind {
    Active,
    Candidate,
    Bedrock,
}

// @table:decisions object=GuardianRouteHeader module=guardian_op
pub const GUARDIAN_ROUTE_HEADER_TABLE: &[(&str, HeaderRouteKind)] = &[
    ("active", HeaderRouteKind::Active),
    ("candidate", HeaderRouteKind::Candidate),
    ("bedrock", HeaderRouteKind::Bedrock),
];

/// Resolves inbound request routing from path and optional `X-HA-Runtime-Target` header.
pub fn resolve_guardian_request_route(
    path: &str,
    target_header: Option<&str>,
) -> GuardianTargetRoute {
    if path.starts_with("/api/guardian/") || path == "/api/guardian" {
        return GuardianTargetRoute::GuardianLocal;
    }
    let Some(raw) = target_header.map(str::trim).filter(|s| !s.is_empty()) else {
        return GuardianTargetRoute::Active;
    };
    let lower = raw.to_ascii_lowercase();
    if let Some((_, kind)) = appsdk_table_engine::find_rule(GUARDIAN_ROUTE_HEADER_TABLE, |&(k, _)| {
        k == lower
    })
    .expect("GUARDIAN_ROUTE_HEADER_TABLE must be conflict-free")
    {
        return match kind {
            HeaderRouteKind::Active => GuardianTargetRoute::Active,
            HeaderRouteKind::Candidate => GuardianTargetRoute::Candidate,
            HeaderRouteKind::Bedrock => GuardianTargetRoute::Bedrock,
        };
    }
    GuardianTargetRoute::NamedRelease(raw.to_string())
}

/// Commit-Confirmed Phase B probation adjudication result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardianProbationDecision {
    Continue,
    Commit,
    RollbackToPrevious,
    FallbackToBedrock,
}

// @table:decisions object=GuardianProbationDecision module=guardian_op
/// Flag order: `[in_probation, healthy_elapsed_ok, crash_limit_hit, health_fail_limit_hit, rss_limit_hit]`
pub const GUARDIAN_PROBATION_DECISION_TABLE: &[FlagRow<GuardianProbationDecision, 5>] = &[
    FlagRow { when: [NOT, ANY, ANY, ANY, ANY], out: GuardianProbationDecision::Continue },
    FlagRow { when: [IS, ANY, IS, ANY, ANY], out: GuardianProbationDecision::RollbackToPrevious },
    FlagRow { when: [IS, ANY, NOT, IS, ANY], out: GuardianProbationDecision::RollbackToPrevious },
    FlagRow { when: [IS, ANY, NOT, NOT, IS], out: GuardianProbationDecision::RollbackToPrevious },
    FlagRow { when: [IS, IS, NOT, NOT, NOT], out: GuardianProbationDecision::Commit },
    FlagRow { when: [IS, NOT, NOT, NOT, NOT], out: GuardianProbationDecision::Continue },
];

/// Evaluates Phase B ephemeral probation state strictly via `GUARDIAN_PROBATION_DECISION_TABLE`.
pub fn evaluate_guardian_probation(
    in_probation: bool,
    healthy_elapsed_ok: bool,
    crash_limit_hit: bool,
    health_fail_limit_hit: bool,
    rss_limit_hit: bool,
) -> GuardianProbationDecision {
    FlagRowPolicy {
        rules: GUARDIAN_PROBATION_DECISION_TABLE,
    }
    .decide([
        in_probation,
        healthy_elapsed_ok,
        crash_limit_hit,
        health_fail_limit_hit,
        rss_limit_hit,
    ])
    .expect("GUARDIAN_PROBATION_DECISION_TABLE must be disjoint and exhaustive")
}

/// Deterministic fallback action chosen when Active cannot stay healthy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardianFailureAction {
    RestartActive,
    RollbackToCommitted,
    RollbackToLkg,
    FallbackToBedrock,
}

// @table:decisions object=GuardianFallbackChain module=guardian_op
/// Flag order: `[has_ephemeral_trial, has_committed_different, has_lkg_different, has_bedrock]`
pub const GUARDIAN_FALLBACK_CHAIN_TABLE: &[FlagRow<GuardianFailureAction, 4>] = &[
    FlagRow { when: [IS, IS, ANY, ANY], out: GuardianFailureAction::RollbackToCommitted },
    FlagRow { when: [IS, NOT, IS, ANY], out: GuardianFailureAction::RollbackToLkg },
    FlagRow { when: [IS, NOT, NOT, IS], out: GuardianFailureAction::FallbackToBedrock },
    FlagRow { when: [IS, NOT, NOT, NOT], out: GuardianFailureAction::RestartActive },
    FlagRow { when: [NOT, ANY, IS, ANY], out: GuardianFailureAction::RollbackToLkg },
    FlagRow { when: [NOT, ANY, NOT, IS], out: GuardianFailureAction::FallbackToBedrock },
    FlagRow { when: [NOT, ANY, NOT, NOT], out: GuardianFailureAction::RestartActive },
];

/// Evaluates the next deterministic fallback step via `GUARDIAN_FALLBACK_CHAIN_TABLE`.
pub fn evaluate_guardian_fallback_chain(
    has_ephemeral_trial: bool,
    has_committed_different: bool,
    has_lkg_different: bool,
    has_bedrock: bool,
) -> GuardianFailureAction {
    FlagRowPolicy {
        rules: GUARDIAN_FALLBACK_CHAIN_TABLE,
    }
    .decide([
        has_ephemeral_trial,
        has_committed_different,
        has_lkg_different,
        has_bedrock,
    ])
    .expect("GUARDIAN_FALLBACK_CHAIN_TABLE must be disjoint and exhaustive")
}

/// Structured append-only audit log entry persisted to `releases/guardian-events.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardianEventRecord {
    pub ts: String,
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_release_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_code: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr_tail: Option<String>,
}

/// Pure lightweight validator for `config.toml` used by Guardian before booting Active.
/// Rejects empty files or any non-empty, non-comment line that is neither `[section]` nor `key = value`.
pub fn is_config_toml_valid(raw: &str) -> bool {
    let mut saw_meaningful = false;
    for raw_line in raw.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        saw_meaningful = true;
        if line.starts_with('[') && line.ends_with(']') {
            let name = line[1..line.len() - 1].trim();
            if name.is_empty() {
                return false;
            }
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            return false;
        };
        if k.trim().is_empty() || v.trim().is_empty() {
            return false;
        }
    }
    saw_meaningful
}

/// Public snapshot served by `GET /api/guardian/status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardianStatusSnapshot {
    pub ok: bool,
    pub active_slot: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_release_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_binary_path: Option<String>,
    pub active_using_bedrock_config: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_rss_mb: Option<f64>,
    pub active_healthy: bool,
    pub committed_release_id: Option<String>,
    pub committed_binary_path: Option<String>,
    pub in_probation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probation_remaining_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probation_release_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_release_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_pid: Option<u32>,
    pub bedrock_available: bool,
    pub bedrock_config_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bedrock_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bedrock_sealed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safe_backup_provider: Option<String>,
    pub guardian_pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guardian_rss_mb: Option<f64>,
    pub rollback_count: u64,
    pub canary_mode: GuardianCanaryMode,
    pub host_available_mem_mb: u64,
    pub releases_disk_bytes: u64,
    pub canary_disk_bytes: u64,
    pub power_tier: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canary_mode_switches_serial_below_512mb() {
        assert_eq!(resolve_guardian_canary_mode(0), GuardianCanaryMode::Serial);
        assert_eq!(resolve_guardian_canary_mode(190), GuardianCanaryMode::Serial);
        assert_eq!(resolve_guardian_canary_mode(511), GuardianCanaryMode::Serial);
        assert_eq!(resolve_guardian_canary_mode(512), GuardianCanaryMode::Parallel);
        assert_eq!(resolve_guardian_canary_mode(6_653), GuardianCanaryMode::Parallel);
    }

    #[test]
    fn request_route_header_and_local_endpoints_resolve_deterministically() {
        assert_eq!(
            resolve_guardian_request_route("/api/guardian/status", None),
            GuardianTargetRoute::GuardianLocal
        );
        assert_eq!(
            resolve_guardian_request_route("/api/guardian/canary", Some("bedrock")),
            GuardianTargetRoute::GuardianLocal
        );
        assert_eq!(
            resolve_guardian_request_route("/api/health", None),
            GuardianTargetRoute::Active
        );
        assert_eq!(
            resolve_guardian_request_route("/api/health", Some("candidate")),
            GuardianTargetRoute::Candidate
        );
        assert_eq!(
            resolve_guardian_request_route("/api/health", Some("bedrock")),
            GuardianTargetRoute::Bedrock
        );
        assert_eq!(
            resolve_guardian_request_route("/api/health", Some("ACTIVE")),
            GuardianTargetRoute::Active
        );
        assert_eq!(
            resolve_guardian_request_route("/api/health", Some("rel-0.1.0-abc")),
            GuardianTargetRoute::NamedRelease("rel-0.1.0-abc".to_string())
        );
    }

    #[test]
    fn probation_table_covers_continue_commit_and_rollback() {
        assert_eq!(
            evaluate_guardian_probation(false, true, true, true, true),
            GuardianProbationDecision::Continue
        );
        assert_eq!(
            evaluate_guardian_probation(true, false, false, false, false),
            GuardianProbationDecision::Continue
        );
        assert_eq!(
            evaluate_guardian_probation(true, true, false, false, false),
            GuardianProbationDecision::Commit
        );
        assert_eq!(
            evaluate_guardian_probation(true, true, true, false, false),
            GuardianProbationDecision::RollbackToPrevious
        );
        assert_eq!(
            evaluate_guardian_probation(true, false, false, true, false),
            GuardianProbationDecision::RollbackToPrevious
        );
        assert_eq!(
            evaluate_guardian_probation(true, false, false, false, true),
            GuardianProbationDecision::RollbackToPrevious
        );
    }

    #[test]
    fn fallback_chain_prefers_committed_then_lkg_then_bedrock() {
        assert_eq!(
            evaluate_guardian_fallback_chain(true, true, true, true),
            GuardianFailureAction::RollbackToCommitted
        );
        assert_eq!(
            evaluate_guardian_fallback_chain(true, false, true, true),
            GuardianFailureAction::RollbackToLkg
        );
        assert_eq!(
            evaluate_guardian_fallback_chain(true, false, false, true),
            GuardianFailureAction::FallbackToBedrock
        );
        assert_eq!(
            evaluate_guardian_fallback_chain(false, false, true, true),
            GuardianFailureAction::RollbackToLkg
        );
        assert_eq!(
            evaluate_guardian_fallback_chain(false, false, false, true),
            GuardianFailureAction::FallbackToBedrock
        );
        assert_eq!(
            evaluate_guardian_fallback_chain(false, false, false, false),
            GuardianFailureAction::RestartActive
        );
    }

    #[test]
    fn config_toml_validator_accepts_valid_and_rejects_corrupt() {
        assert!(is_config_toml_valid("[serve]\nport = 10086\n# comment\nhost = \"0.0.0.0\"\n"));
        assert!(!is_config_toml_valid(""));
        assert!(!is_config_toml_valid("   \n# only comments\n"));
        assert!(!is_config_toml_valid("INVALID_TOML_GARBAGE"));
        assert!(!is_config_toml_valid("[serve]\nport =\n"));
        assert!(!is_config_toml_valid("[]\nport = 10086\n"));
    }
}
