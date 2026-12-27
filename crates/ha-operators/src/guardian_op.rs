// @chip:circuit-pure
//! Zero-IO pure policy tables and wire schemas for Dual-Runtime Immortal Guardian.
//!
//! Covers canary parallelism selection (memory-adaptive serial mode on low-RAM nodes),
//! per-request versioned dispatch routing (`X-HA-Runtime-Target`), Commit-Confirmed
//! probation adjudication, watchdog circuit-breaker / crash-window / backoff step logic,
//! and deterministic fallback chains (`Committed -> LKG -> Bedrock`).

use pipeline_runtime::operators::{
    flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT},
    lut, mux, parse_gate, timer,
};
use serde::{Deserialize, Serialize};

pub use pipeline_runtime::operators::timer::{CircuitBreakerOut, CircuitBreakerState, CircuitState};

/// Canonical runtime slot managed by Guardian.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardianSlot {
    Active,
    Candidate,
    Bedrock,
    Lkg,
}

// @table:protocols id=guardian_op.slot_labels direction=ui
const GUARDIAN_SLOT_LABEL_TABLE: &[(GuardianSlot, &'static str)] = &[
    (GuardianSlot::Active, "active"),
    (GuardianSlot::Candidate, "candidate"),
    (GuardianSlot::Bedrock, "bedrock"),
    (GuardianSlot::Lkg, "lkg"),
];

impl GuardianSlot {
    pub fn as_str(self) -> &'static str {
        lut::map_key_or(GUARDIAN_SLOT_LABEL_TABLE, &self, "active")
            .expect("GUARDIAN_SLOT_LABEL_TABLE must be conflict-free")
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

pub const GUARDIAN_SERIAL_CANARY_THRESHOLD_MB: u64 = 512;

// @table:decisions id=guardian_op.canary_mode hit=unique object=GuardianCanaryMode
pub const GUARDIAN_CANARY_MODE_TABLE: &[lut::RangeBucketRow<u64, GuardianCanaryMode>] = &[
    lut::RangeBucketRow {
        min_incl: Some(0),
        max_excl: Some(GUARDIAN_SERIAL_CANARY_THRESHOLD_MB),
        out: GuardianCanaryMode::Serial,
    },
    lut::RangeBucketRow {
        min_incl: Some(GUARDIAN_SERIAL_CANARY_THRESHOLD_MB),
        max_excl: None,
        out: GuardianCanaryMode::Parallel,
    },
];

/// Selects `Serial` canary mode when host available memory is strictly below 512 MiB.
pub fn resolve_guardian_canary_mode(avail_mem_mb: u64) -> GuardianCanaryMode {
    lut::range_bucket_lut(GUARDIAN_CANARY_MODE_TABLE, avail_mem_mb)
        .unwrap_or(GuardianCanaryMode::Serial)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderRouteKind {
    Active,
    Candidate,
    Bedrock,
}

// @table:protocols id=guardian_op.route_headers direction=req_in protocol=guardian_route_header
pub const GUARDIAN_ROUTE_HEADER_TABLE: &[(&str, HeaderRouteKind)] = &[
    ("active", HeaderRouteKind::Active),
    ("candidate", HeaderRouteKind::Candidate),
    ("bedrock", HeaderRouteKind::Bedrock),
];

const HEADER_ROUTE_BUILDERS: &[(HeaderRouteKind, fn() -> GuardianTargetRoute)] = &[
    (HeaderRouteKind::Active, || GuardianTargetRoute::Active),
    (HeaderRouteKind::Candidate, || GuardianTargetRoute::Candidate),
    (HeaderRouteKind::Bedrock, || GuardianTargetRoute::Bedrock),
];

/// Resolves inbound request routing from path and optional `X-HA-Runtime-Target` header.
pub fn resolve_guardian_request_route(
    path: &str,
    target_header: Option<&str>,
) -> GuardianTargetRoute {
    let is_local = path.starts_with("/api/guardian/") || path == "/api/guardian";
    mux::mux2_lazy(
        is_local,
        target_header,
        |_| GuardianTargetRoute::GuardianLocal,
        |hdr| {
            parse_gate::first_non_empty(&[hdr])
                .map(|raw| {
                    let lower = raw.to_ascii_lowercase();
                    lut::lookup_value(GUARDIAN_ROUTE_HEADER_TABLE, &lower.as_str())
                        .expect("GUARDIAN_ROUTE_HEADER_TABLE must be conflict-free")
                        .and_then(|kind| {
                            lut::lookup_value(HEADER_ROUTE_BUILDERS, &kind)
                                .expect("HEADER_ROUTE_BUILDERS must be conflict-free")
                        })
                        .map(|build| build())
                        .unwrap_or_else(|| GuardianTargetRoute::NamedRelease(raw.to_string()))
                })
                .unwrap_or(GuardianTargetRoute::Active)
        },
    )
}

// @table:protocols id=guardian_op.rollback_targets direction=req_in protocol=guardian_rollback_target
const GUARDIAN_ROLLBACK_TARGET_TABLE: &[(&str, GuardianFailureAction)] = &[
    ("bedrock", GuardianFailureAction::FallbackToBedrock),
    ("lkg", GuardianFailureAction::RollbackToLkg),
    ("committed", GuardianFailureAction::RollbackToCommitted),
];

/// Resolves an explicit rollback target header/argument via `GUARDIAN_ROLLBACK_TARGET_TABLE`.
pub fn resolve_guardian_rollback_target(
    requested_target: Option<&str>,
) -> Option<GuardianFailureAction> {
    parse_gate::first_non_empty(&[requested_target]).and_then(|raw| {
        let lower = raw.to_ascii_lowercase();
        lut::lookup_value(GUARDIAN_ROLLBACK_TARGET_TABLE, &lower.as_str())
            .expect("GUARDIAN_ROLLBACK_TARGET_TABLE must be conflict-free")
    })
}

/// Declarative watchdog policy thresholds sunk from the supervisor shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardianWatchdogPolicy {
    pub health_consecutive_fail_limit: u32,
    pub crash_window_secs: u64,
    pub crash_limit_in_window: usize,
    pub circuit_open_timeout_ms: u64,
}

pub const GUARDIAN_WATCHDOG_POLICY: GuardianWatchdogPolicy = GuardianWatchdogPolicy {
    health_consecutive_fail_limit: 3,
    crash_window_secs: 60,
    crash_limit_in_window: 3,
    circuit_open_timeout_ms: 10_000,
};

pub const GUARDIAN_HEALTH_CONSECUTIVE_FAIL_LIMIT: u32 =
    GUARDIAN_WATCHDOG_POLICY.health_consecutive_fail_limit;
pub const GUARDIAN_CRASH_WINDOW_SECS: u64 = GUARDIAN_WATCHDOG_POLICY.crash_window_secs;
pub const GUARDIAN_CRASH_LIMIT_IN_WINDOW: usize = GUARDIAN_WATCHDOG_POLICY.crash_limit_in_window;

pub const GUARDIAN_HEALTH_BREAKER_CONFIG: timer::CircuitBreakerConfig =
    timer::CircuitBreakerConfig {
        failure_threshold: GUARDIAN_HEALTH_CONSECUTIVE_FAIL_LIMIT as u8,
        success_threshold: 1,
        open_timeout_ms: GUARDIAN_WATCHDOG_POLICY.circuit_open_timeout_ms,
    };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardianCrashAction {
    RestartActive,
    Rollback,
}

// @table:decisions id=guardian_op.retry_backoff hit=unique object=GuardianCrashAction
pub const GUARDIAN_RETRY_BACKOFF_TABLE: &[timer::RetryBackoffRow<GuardianCrashAction>] = &[
    timer::RetryBackoffRow {
        min_attempt: 1,
        max_attempt: Some(2),
        action: GuardianCrashAction::RestartActive,
        base_delay_ms: 250,
        multiplier_num: 2,
        multiplier_den: 1,
        max_delay_ms: 1_000,
    },
    timer::RetryBackoffRow {
        min_attempt: 3,
        max_attempt: None,
        action: GuardianCrashAction::Rollback,
        base_delay_ms: 0,
        multiplier_num: 1,
        multiplier_den: 1,
        max_delay_ms: 0,
    },
];

// @table:decisions id=guardian_op.crash_action hit=unique object=GuardianCrashAction
/// Fact order: `[in_probation, crash_limit_hit]`
pub const GUARDIAN_CRASH_ACTION_TABLE: &[FlagRow<GuardianCrashAction, 2>] = &[
    FlagRow { when: [IS, ANY], out: GuardianCrashAction::Rollback },
    FlagRow { when: [NOT, IS], out: GuardianCrashAction::Rollback },
    FlagRow { when: [NOT, NOT], out: GuardianCrashAction::RestartActive },
];

/// Fixed-window crash counter register advanced strictly by `timer::fixed_window_quota_step`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GuardianCrashWindowState {
    pub window_start_ms: u64,
    pub count: u64,
}

/// Pure output of recording one Active process exit/crash event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardianCrashStepOutcome {
    pub next_window: GuardianCrashWindowState,
    pub crashes_in_window: u64,
    pub limit_hit: bool,
    pub action: GuardianCrashAction,
    pub retry_delay_ms: u64,
}

/// Initial closed health circuit-breaker state for Active runtime monitoring.
pub const fn initial_guardian_health_breaker() -> timer::CircuitBreakerState {
    timer::CircuitBreakerState {
        phase: timer::CircuitState::Closed,
        failure_streak: 0,
        success_streak: 0,
        opened_at_ms: None,
    }
}

/// Advances Guardian's consecutive health-failure circuit breaker by one probe sample.
pub fn step_guardian_health_tick(
    breaker: timer::CircuitBreakerState,
    health_ok: bool,
    now_ms: u64,
) -> timer::CircuitBreakerOut {
    let event = mux::mux2(
        health_ok,
        timer::CircuitBreakerEvent::Success,
        timer::CircuitBreakerEvent::Failure,
    );
    timer::circuit_breaker_step(breaker, GUARDIAN_HEALTH_BREAKER_CONFIG, event, now_ms)
}

/// Advances the fixed-window crash counter and computes the crash action and retry backoff.
pub fn step_guardian_crash_window(
    window: GuardianCrashWindowState,
    in_probation: bool,
    now_ms: u64,
) -> GuardianCrashStepOutcome {
    let window_ms = GUARDIAN_CRASH_WINDOW_SECS.saturating_mul(1_000);
    let quota = timer::fixed_window_quota_step(
        now_ms,
        window.window_start_ms,
        window_ms,
        window.count,
        GUARDIAN_CRASH_LIMIT_IN_WINDOW as u64,
        1,
    );
    let limit_hit = !quota.allowed || quota.remaining == 0;
    let crashes_in_window = quota
        .next_count
        .saturating_add(mux::mux2(quota.allowed, 0, 1));
    let attempt = u32::try_from(crashes_in_window.max(1)).unwrap_or(u32::MAX);
    let retry_out = timer::retry_backoff_fold(GUARDIAN_RETRY_BACKOFF_TABLE, attempt)
        .unwrap_or(timer::RetryBackoffOut {
            action: GuardianCrashAction::Rollback,
            delay_ms: 0,
        });
    let action = FlagRowPolicy {
        rules: GUARDIAN_CRASH_ACTION_TABLE,
    }
    .decide([in_probation, limit_hit])
    .expect("GUARDIAN_CRASH_ACTION_TABLE must be disjoint and exhaustive");
    GuardianCrashStepOutcome {
        next_window: GuardianCrashWindowState {
            window_start_ms: quota.next_window_start_ms,
            count: quota.next_count,
        },
        crashes_in_window,
        limit_hit,
        action,
        retry_delay_ms: retry_out.delay_ms,
    }
}

/// Pure decision returned by [`evaluate_guardian_watchdog_tick`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardianWatchdogOutcome {
    Continue,
    CommitProbation,
    Rollback {
        target: Option<&'static str>,
        reason: &'static str,
    },
}

// @table:decisions id=guardian_op.watchdog_rollback_reason hit=unique object=GuardianWatchdogOutcome
/// Fact order: `[in_probation, rss_exceeded, health_fail_limit_hit]`
pub const GUARDIAN_WATCHDOG_ROLLBACK_REASON_TABLE: &[FlagRow<&'static str, 3>] = &[
    FlagRow { when: [IS, IS, ANY], out: "probation_rss_limit_exceeded" },
    FlagRow { when: [IS, NOT, ANY], out: "probation_health_failed" },
    FlagRow { when: [NOT, IS, ANY], out: "steady_state_rss_limit_exceeded" },
    FlagRow { when: [NOT, NOT, IS], out: "steady_state_health_failed" },
    FlagRow { when: [NOT, NOT, NOT], out: "" },
];

const PROBATION_OUTCOME_CODE_TABLE: &[(GuardianProbationDecision, u8)] = &[
    (GuardianProbationDecision::Continue, 0),
    (GuardianProbationDecision::Commit, 1),
    (GuardianProbationDecision::RollbackToPrevious, 2),
    (GuardianProbationDecision::FallbackToBedrock, 3),
];

/// Evaluates one periodic watchdog tick across both probation and steady-state modes.
pub fn evaluate_guardian_watchdog_tick(
    in_probation: bool,
    healthy_elapsed_ok: bool,
    crash_limit_hit: bool,
    health_fail_limit_hit: bool,
    rss_exceeded: bool,
) -> GuardianWatchdogOutcome {
    let decision = evaluate_guardian_probation(
        in_probation,
        healthy_elapsed_ok,
        crash_limit_hit,
        health_fail_limit_hit,
        rss_exceeded,
    );
    let reason = FlagRowPolicy {
        rules: GUARDIAN_WATCHDOG_ROLLBACK_REASON_TABLE,
    }
    .decide([in_probation, rss_exceeded, health_fail_limit_hit])
    .expect("GUARDIAN_WATCHDOG_ROLLBACK_REASON_TABLE must be disjoint and exhaustive");
    let code = lut::map_key_or(PROBATION_OUTCOME_CODE_TABLE, &decision, 0)
        .expect("PROBATION_OUTCOME_CODE_TABLE must be conflict-free");
    let steady_rollback = !in_probation && (health_fail_limit_hit || rss_exceeded);
    mux::priority_mux(
        [
            (code == 1, GuardianWatchdogOutcome::CommitProbation),
            (
                code == 2,
                GuardianWatchdogOutcome::Rollback {
                    target: None,
                    reason,
                },
            ),
            (
                code == 3,
                GuardianWatchdogOutcome::Rollback {
                    target: Some("bedrock"),
                    reason: "probation_fallback_bedrock",
                },
            ),
            (
                steady_rollback,
                GuardianWatchdogOutcome::Rollback {
                    target: None,
                    reason,
                },
            ),
        ],
        GuardianWatchdogOutcome::Continue,
    )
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

fn is_config_toml_line_valid(line: &str) -> bool {
    let is_section = line.starts_with('[')
        && line.ends_with(']')
        && !line
            .get(1..line.len().saturating_sub(1))
            .unwrap_or("")
            .trim()
            .is_empty();
    let is_kv = line
        .split_once('=')
        .is_some_and(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty());
    is_section || is_kv
}

/// Pure lightweight validator for `config.toml` used by Guardian before booting Active.
/// Rejects empty files or any non-empty, non-comment line that is neither `[section]` nor `key = value`.
pub fn is_config_toml_valid(raw: &str) -> bool {
    let mut meaningful = raw
        .lines()
        .map(|raw_line| raw_line.split('#').next().unwrap_or("").trim())
        .filter(|line| !line.is_empty())
        .peekable();
    let has_meaningful = meaningful.peek().is_some();
    has_meaningful && meaningful.all(is_config_toml_line_valid)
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

    #[test]
    fn watchdog_health_breaker_and_crash_window_step_deterministically() {
        let mut breaker = initial_guardian_health_breaker();
        let o1 = step_guardian_health_tick(breaker, false, 1_000);
        assert!(o1.allowed);
        let o2 = step_guardian_health_tick(o1.state, false, 2_000);
        assert!(o2.allowed);
        let o3 = step_guardian_health_tick(o2.state, false, 3_000);
        assert!(!o3.allowed);
        assert_eq!(o3.state.phase, CircuitState::Open);
        breaker = step_guardian_health_tick(initial_guardian_health_breaker(), true, 4_000).state;
        assert_eq!(breaker.failure_streak, 0);

        let w0 = GuardianCrashWindowState::default();
        let c1 = step_guardian_crash_window(w0, false, 1_000);
        assert_eq!(c1.crashes_in_window, 1);
        assert!(!c1.limit_hit);
        assert_eq!(c1.action, GuardianCrashAction::RestartActive);
        assert_eq!(c1.retry_delay_ms, 250);

        let c2 = step_guardian_crash_window(c1.next_window, false, 10_000);
        assert_eq!(c2.crashes_in_window, 2);
        assert!(!c2.limit_hit);
        assert_eq!(c2.action, GuardianCrashAction::RestartActive);
        assert_eq!(c2.retry_delay_ms, 500);

        let c3 = step_guardian_crash_window(c2.next_window, false, 20_000);
        assert_eq!(c3.crashes_in_window, 3);
        assert!(c3.limit_hit);
        assert_eq!(c3.action, GuardianCrashAction::Rollback);

        let prob_crash = step_guardian_crash_window(w0, true, 1_000);
        assert_eq!(prob_crash.action, GuardianCrashAction::Rollback);

        let after_window = step_guardian_crash_window(c3.next_window, false, 65_000);
        assert_eq!(after_window.crashes_in_window, 1);
        assert!(!after_window.limit_hit);
        assert_eq!(after_window.action, GuardianCrashAction::RestartActive);
    }

    #[test]
    fn watchdog_tick_and_rollback_target_tables() {
        assert_eq!(
            resolve_guardian_rollback_target(Some(" BEDROCK ")),
            Some(GuardianFailureAction::FallbackToBedrock)
        );
        assert_eq!(
            resolve_guardian_rollback_target(Some("lkg")),
            Some(GuardianFailureAction::RollbackToLkg)
        );
        assert_eq!(
            resolve_guardian_rollback_target(Some("committed")),
            Some(GuardianFailureAction::RollbackToCommitted)
        );
        assert_eq!(resolve_guardian_rollback_target(Some("unknown")), None);
        assert_eq!(resolve_guardian_rollback_target(None), None);

        assert_eq!(
            evaluate_guardian_watchdog_tick(true, true, false, false, false),
            GuardianWatchdogOutcome::CommitProbation
        );
        assert_eq!(
            evaluate_guardian_watchdog_tick(true, false, false, false, true),
            GuardianWatchdogOutcome::Rollback {
                target: None,
                reason: "probation_rss_limit_exceeded",
            }
        );
        assert_eq!(
            evaluate_guardian_watchdog_tick(false, false, false, true, false),
            GuardianWatchdogOutcome::Rollback {
                target: None,
                reason: "steady_state_health_failed",
            }
        );
        assert_eq!(
            evaluate_guardian_watchdog_tick(false, false, false, false, true),
            GuardianWatchdogOutcome::Rollback {
                target: None,
                reason: "steady_state_rss_limit_exceeded",
            }
        );
        assert_eq!(
            evaluate_guardian_watchdog_tick(false, false, false, false, false),
            GuardianWatchdogOutcome::Continue
        );
    }
}
