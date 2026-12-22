//! Pure Zero-IO Ontology-Bound FSM, Fallback Policy & Telemetry Aggregator for
//! Unified Hot-Load Overrides (`skill | prompt | tool`) under `~/.humanagent/overrides/`.
//!
//! Zero `std::fs`, `std::net`, or `std::process` calls live here so `ha-operators/build.rs` G7
//! stays strictly pure.

use super::table_engine::{
    declare_ontology_transitions, ontology_evaluate_transition, TransitionRule,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const DEFAULT_CIRCUIT_BREAKER_THRESHOLD: u32 = 3;
pub const DEFAULT_TOOL_OVERRIDE_TIMEOUT_MS: u64 = 15_000;
pub const DEFAULT_WATCH_MIN_SAMPLES: u64 = 5;
pub const DEFAULT_WATCH_TARGET_SUCCESS_RATE_PCT: u64 = 85;
pub const MAX_OVERRIDE_SLUG_LEN: usize = 64;
pub const MAX_HOT_OVERRIDE_CONTENT_BYTES: usize = 128_000;
pub const MAX_HOT_OVERRIDE_TEST_BYTES: usize = 65_536;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotOverrideKind {
    Skill,
    Prompt,
    Tool,
}

impl HotOverrideKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Skill => "skill",
            Self::Prompt => "prompt",
            Self::Tool => "tool",
        }
    }

    pub fn dir_name(self) -> &'static str {
        match self {
            Self::Skill => "skills",
            Self::Prompt => "prompts",
            Self::Tool => "tools",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "skill" | "skills" => Some(Self::Skill),
            "prompt" | "prompts" => Some(Self::Prompt),
            "tool" | "tools" => Some(Self::Tool),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptOverrideMode {
    #[default]
    Overlay,
    Replace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotOverrideStatus {
    #[default]
    Disabled,
    Active,
    Verifying,
    CircuitBroken,
    RolledBack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotOverrideOp {
    Activate,
    EnterVerify,
    Confirm,
    RecordSuccess,
    RecordFailure,
    TripCircuit,
    Rollback,
    Disable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetLayerSource {
    RoleEvolution,
    ProjectOverride,
    GlobalHotOverride,
    Builtin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotOverrideFallbackDecision {
    UseHotOverride,
    FallbackToBuiltin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvolutionRecommendation {
    KeepObserving,
    Healthy,
    NeedsImprovement,
    AutoRollbackRecommended,
    ReadyToGraduateToSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HotToolManifest {
    pub entrypoint: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_tool_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_true")]
    pub allow_builtin_fallback: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

fn default_tool_timeout_ms() -> u64 {
    DEFAULT_TOOL_OVERRIDE_TIMEOUT_MS
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HotOverrideEntryState {
    pub kind: HotOverrideKind,
    pub id: String,
    pub status: HotOverrideStatus,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_known_good_version: Option<String>,
    #[serde(default)]
    pub mode: PromptOverrideMode,
    #[serde(default = "default_true")]
    pub allow_builtin_fallback: bool,
    #[serde(default)]
    pub consecutive_failures: u32,
    #[serde(default)]
    pub next_version_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reason: Option<String>,
    pub updated_at_ms: u64,
}

impl HotOverrideEntryState {
    pub fn asset_key(kind: HotOverrideKind, id: &str) -> String {
        format!("{}:{id}", kind.as_str())
    }

    pub fn new(kind: HotOverrideKind, id: impl Into<String>, now_ms: u64) -> Self {
        Self {
            kind,
            id: id.into(),
            status: HotOverrideStatus::Disabled,
            enabled: false,
            active_version: None,
            last_known_good_version: None,
            mode: PromptOverrideMode::Overlay,
            allow_builtin_fallback: true,
            consecutive_failures: 0,
            next_version_seq: 1,
            last_error: None,
            last_reason: None,
            updated_at_ms: now_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DryRunBinding {
    pub task_id: String,
    pub kind: HotOverrideKind,
    pub id: String,
    pub version: String,
    #[serde(default)]
    pub mode: PromptOverrideMode,
    #[serde(default = "default_true")]
    pub allow_builtin_fallback: bool,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HotOverrideRegistryState {
    #[serde(default)]
    pub entries: BTreeMap<String, HotOverrideEntryState>,
    #[serde(default)]
    pub dry_run_bindings: BTreeMap<String, DryRunBinding>,
    #[serde(default)]
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchedEvolutionTarget {
    pub kind: HotOverrideKind,
    pub id: String,
    #[serde(default = "default_min_samples")]
    pub min_samples: u64,
    #[serde(default = "default_target_success_rate_pct")]
    pub target_success_rate_pct: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default)]
    pub added_at_ms: u64,
}

fn default_min_samples() -> u64 {
    DEFAULT_WATCH_MIN_SAMPLES
}

fn default_target_success_rate_pct() -> u64 {
    DEFAULT_WATCH_TARGET_SUCCESS_RATE_PCT
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchedTargetsConfig {
    #[serde(default)]
    pub targets: Vec<WatchedEvolutionTarget>,
}

impl Default for WatchedTargetsConfig {
    fn default() -> Self {
        Self {
            targets: vec![WatchedEvolutionTarget {
                kind: HotOverrideKind::Skill,
                id: "web-search".to_string(),
                min_samples: DEFAULT_WATCH_MIN_SAMPLES,
                target_success_rate_pct: DEFAULT_WATCH_TARGET_SUCCESS_RATE_PCT,
                notes: Some(
                    "Default watched web-search skill for TechMaster reflective optimization"
                        .to_string(),
                ),
                added_at_ms: 0,
            }],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverrideTelemetryRecord {
    pub ts_ms: u64,
    pub kind: HotOverrideKind,
    pub id: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub ok: bool,
    pub latency_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceTelemetryStats {
    pub total: u64,
    pub ok: u64,
    pub fail: u64,
    pub success_rate_pct: u64,
    pub avg_latency_ms: u64,
    pub p50_latency_ms: u64,
    pub p95_latency_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetTelemetrySummary {
    pub kind: HotOverrideKind,
    pub id: String,
    pub total: u64,
    pub ok: u64,
    pub fail: u64,
    pub success_rate_pct: u64,
    pub avg_latency_ms: u64,
    pub p50_latency_ms: u64,
    pub p95_latency_ms: u64,
    pub override_stats: SourceTelemetryStats,
    pub builtin_stats: SourceTelemetryStats,
    pub top_errors: Vec<(String, u64)>,
    pub recent_failures: Vec<OverrideTelemetryRecord>,
    pub recommendation: EvolutionRecommendation,
    pub recommendation_reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetAuditVerdict {
    pub kind: HotOverrideKind,
    pub id: String,
    pub status: HotOverrideStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_version: Option<String>,
    pub min_samples: u64,
    pub target_success_rate_pct: u64,
    pub summary: TargetTelemetrySummary,
}

// @table:transitions object=HotOverrideAsset module=hot_override_fsm_op initial=Disabled
pub(crate) const HOT_OVERRIDE_TRANSITIONS: &[TransitionRule<HotOverrideStatus, HotOverrideOp>] = &[
    TransitionRule::new(HotOverrideStatus::Disabled, HotOverrideOp::Activate, HotOverrideStatus::Active),
    TransitionRule::new(HotOverrideStatus::Disabled, HotOverrideOp::EnterVerify, HotOverrideStatus::Verifying),
    TransitionRule::new(HotOverrideStatus::Disabled, HotOverrideOp::Disable, HotOverrideStatus::Disabled),
    TransitionRule::new(HotOverrideStatus::Disabled, HotOverrideOp::Rollback, HotOverrideStatus::RolledBack),
    TransitionRule::new(HotOverrideStatus::Active, HotOverrideOp::Activate, HotOverrideStatus::Active),
    TransitionRule::new(HotOverrideStatus::Active, HotOverrideOp::EnterVerify, HotOverrideStatus::Verifying),
    TransitionRule::new(HotOverrideStatus::Active, HotOverrideOp::RecordSuccess, HotOverrideStatus::Active),
    TransitionRule::new(HotOverrideStatus::Active, HotOverrideOp::RecordFailure, HotOverrideStatus::Active),
    TransitionRule::new(HotOverrideStatus::Active, HotOverrideOp::TripCircuit, HotOverrideStatus::CircuitBroken),
    TransitionRule::new(HotOverrideStatus::Active, HotOverrideOp::Rollback, HotOverrideStatus::RolledBack),
    TransitionRule::new(HotOverrideStatus::Active, HotOverrideOp::Disable, HotOverrideStatus::Disabled),
    TransitionRule::new(HotOverrideStatus::Verifying, HotOverrideOp::Confirm, HotOverrideStatus::Active),
    TransitionRule::new(HotOverrideStatus::Verifying, HotOverrideOp::Activate, HotOverrideStatus::Active),
    TransitionRule::new(HotOverrideStatus::Verifying, HotOverrideOp::RecordSuccess, HotOverrideStatus::Verifying),
    TransitionRule::new(HotOverrideStatus::Verifying, HotOverrideOp::RecordFailure, HotOverrideStatus::Verifying),
    TransitionRule::new(HotOverrideStatus::Verifying, HotOverrideOp::TripCircuit, HotOverrideStatus::CircuitBroken),
    TransitionRule::new(HotOverrideStatus::Verifying, HotOverrideOp::Rollback, HotOverrideStatus::RolledBack),
    TransitionRule::new(HotOverrideStatus::Verifying, HotOverrideOp::Disable, HotOverrideStatus::Disabled),
    TransitionRule::new(HotOverrideStatus::CircuitBroken, HotOverrideOp::Activate, HotOverrideStatus::Active),
    TransitionRule::new(HotOverrideStatus::CircuitBroken, HotOverrideOp::EnterVerify, HotOverrideStatus::Verifying),
    TransitionRule::new(HotOverrideStatus::CircuitBroken, HotOverrideOp::Rollback, HotOverrideStatus::RolledBack),
    TransitionRule::new(HotOverrideStatus::CircuitBroken, HotOverrideOp::Disable, HotOverrideStatus::Disabled),
    TransitionRule::new(HotOverrideStatus::RolledBack, HotOverrideOp::Activate, HotOverrideStatus::Active),
    TransitionRule::new(HotOverrideStatus::RolledBack, HotOverrideOp::EnterVerify, HotOverrideStatus::Verifying),
    TransitionRule::new(HotOverrideStatus::RolledBack, HotOverrideOp::Rollback, HotOverrideStatus::RolledBack),
    TransitionRule::new(HotOverrideStatus::RolledBack, HotOverrideOp::Disable, HotOverrideStatus::Disabled),
];

declare_ontology_transitions!(
    pub(crate) fn hot_override_transitions(
        "HotOverrideAsset",
        HOT_OVERRIDE_TRANSITIONS: TransitionRule<HotOverrideStatus, HotOverrideOp>
    )
);

pub fn evaluate_hot_override_transition(
    status: HotOverrideStatus,
    op: HotOverrideOp,
) -> Result<HotOverrideStatus, String> {
    ontology_evaluate_transition(
        hot_override_transitions(),
        status,
        op,
        &(),
        |_, _| "invalid HotOverrideAsset transition",
    )
}

#[derive(Debug, Clone, Copy)]
pub struct HotOverrideFallbackRule {
    pub exists: Option<bool>,
    pub enabled: Option<bool>,
    pub status: Option<HotOverrideStatus>,
    pub validation_ok: Option<bool>,
    pub circuit_tripped: Option<bool>,
    pub decision: HotOverrideFallbackDecision,
    pub reason: &'static str,
}

// @table:decisions object=HotOverrideAsset module=hot_override_fsm_op
pub const HOT_OVERRIDE_FALLBACK_TABLE: &[HotOverrideFallbackRule] = &[
    HotOverrideFallbackRule {
        exists: Some(false),
        enabled: None,
        status: None,
        validation_ok: None,
        circuit_tripped: None,
        decision: HotOverrideFallbackDecision::FallbackToBuiltin,
        reason: "override_missing",
    },
    HotOverrideFallbackRule {
        exists: Some(true),
        enabled: Some(false),
        status: None,
        validation_ok: None,
        circuit_tripped: None,
        decision: HotOverrideFallbackDecision::FallbackToBuiltin,
        reason: "override_disabled",
    },
    HotOverrideFallbackRule {
        exists: Some(true),
        enabled: Some(true),
        status: Some(HotOverrideStatus::Disabled),
        validation_ok: None,
        circuit_tripped: None,
        decision: HotOverrideFallbackDecision::FallbackToBuiltin,
        reason: "status_disabled",
    },
    HotOverrideFallbackRule {
        exists: Some(true),
        enabled: Some(true),
        status: Some(HotOverrideStatus::RolledBack),
        validation_ok: None,
        circuit_tripped: None,
        decision: HotOverrideFallbackDecision::FallbackToBuiltin,
        reason: "status_rolled_back",
    },
    HotOverrideFallbackRule {
        exists: Some(true),
        enabled: Some(true),
        status: Some(HotOverrideStatus::CircuitBroken),
        validation_ok: None,
        circuit_tripped: None,
        decision: HotOverrideFallbackDecision::FallbackToBuiltin,
        reason: "status_circuit_broken",
    },
    HotOverrideFallbackRule {
        exists: Some(true),
        enabled: Some(true),
        status: Some(HotOverrideStatus::Active),
        validation_ok: Some(false),
        circuit_tripped: None,
        decision: HotOverrideFallbackDecision::FallbackToBuiltin,
        reason: "validation_failed",
    },
    HotOverrideFallbackRule {
        exists: Some(true),
        enabled: Some(true),
        status: Some(HotOverrideStatus::Verifying),
        validation_ok: Some(false),
        circuit_tripped: None,
        decision: HotOverrideFallbackDecision::FallbackToBuiltin,
        reason: "validation_failed",
    },
    HotOverrideFallbackRule {
        exists: Some(true),
        enabled: Some(true),
        status: Some(HotOverrideStatus::Active),
        validation_ok: Some(true),
        circuit_tripped: Some(true),
        decision: HotOverrideFallbackDecision::FallbackToBuiltin,
        reason: "consecutive_failure_circuit_tripped",
    },
    HotOverrideFallbackRule {
        exists: Some(true),
        enabled: Some(true),
        status: Some(HotOverrideStatus::Verifying),
        validation_ok: Some(true),
        circuit_tripped: Some(true),
        decision: HotOverrideFallbackDecision::FallbackToBuiltin,
        reason: "consecutive_failure_circuit_tripped",
    },
    HotOverrideFallbackRule {
        exists: Some(true),
        enabled: Some(true),
        status: Some(HotOverrideStatus::Active),
        validation_ok: Some(true),
        circuit_tripped: Some(false),
        decision: HotOverrideFallbackDecision::UseHotOverride,
        reason: "override_active_healthy",
    },
    HotOverrideFallbackRule {
        exists: Some(true),
        enabled: Some(true),
        status: Some(HotOverrideStatus::Verifying),
        validation_ok: Some(true),
        circuit_tripped: Some(false),
        decision: HotOverrideFallbackDecision::UseHotOverride,
        reason: "override_verifying",
    },
];

pub fn evaluate_hot_override_fallback(
    exists: bool,
    enabled: bool,
    status: HotOverrideStatus,
    validation_ok: bool,
    consecutive_failures: u32,
) -> (HotOverrideFallbackDecision, &'static str) {
    let circuit_tripped = consecutive_failures >= DEFAULT_CIRCUIT_BREAKER_THRESHOLD;
    let rule = appsdk_table_engine::find_rule(HOT_OVERRIDE_FALLBACK_TABLE, |r| {
        r.exists.is_none_or(|v| v == exists)
            && r.enabled.is_none_or(|v| v == enabled)
            && r.status.is_none_or(|v| v == status)
            && r.validation_ok.is_none_or(|v| v == validation_ok)
            && r.circuit_tripped.is_none_or(|v| v == circuit_tripped)
    })
    .ok()
    .flatten();
    match rule {
        Some(r) => (r.decision, r.reason),
        None => (
            HotOverrideFallbackDecision::FallbackToBuiltin,
            "no_matching_fallback_rule",
        ),
    }
}

#[derive(Debug, Clone, Copy)]
pub struct HotOverrideRecommendationRule {
    pub circuit_broken: Option<bool>,
    pub has_enough_samples: Option<bool>,
    pub has_override_samples: Option<bool>,
    pub override_worse_than_builtin: Option<bool>,
    pub below_target: Option<bool>,
    pub override_ready_to_graduate: Option<bool>,
    pub recommendation: EvolutionRecommendation,
    pub reason: &'static str,
}

// @table:decisions object=HotOverrideAsset module=hot_override_fsm_op
pub const HOT_OVERRIDE_RECOMMENDATION_TABLE: &[HotOverrideRecommendationRule] = &[
    HotOverrideRecommendationRule {
        circuit_broken: Some(true),
        has_enough_samples: None,
        has_override_samples: None,
        override_worse_than_builtin: None,
        below_target: None,
        override_ready_to_graduate: None,
        recommendation: EvolutionRecommendation::AutoRollbackRecommended,
        reason: "override_circuit_broken",
    },
    HotOverrideRecommendationRule {
        circuit_broken: Some(false),
        has_enough_samples: Some(false),
        has_override_samples: None,
        override_worse_than_builtin: None,
        below_target: None,
        override_ready_to_graduate: None,
        recommendation: EvolutionRecommendation::KeepObserving,
        reason: "insufficient_samples",
    },
    HotOverrideRecommendationRule {
        circuit_broken: Some(false),
        has_enough_samples: Some(true),
        has_override_samples: Some(true),
        override_worse_than_builtin: Some(true),
        below_target: None,
        override_ready_to_graduate: None,
        recommendation: EvolutionRecommendation::AutoRollbackRecommended,
        reason: "override_worse_than_builtin",
    },
    HotOverrideRecommendationRule {
        circuit_broken: Some(false),
        has_enough_samples: Some(true),
        has_override_samples: Some(false),
        override_worse_than_builtin: None,
        below_target: Some(true),
        override_ready_to_graduate: None,
        recommendation: EvolutionRecommendation::NeedsImprovement,
        reason: "builtin_below_target_success_rate",
    },
    HotOverrideRecommendationRule {
        circuit_broken: Some(false),
        has_enough_samples: Some(true),
        has_override_samples: Some(true),
        override_worse_than_builtin: Some(false),
        below_target: Some(true),
        override_ready_to_graduate: None,
        recommendation: EvolutionRecommendation::NeedsImprovement,
        reason: "override_below_target_success_rate",
    },
    HotOverrideRecommendationRule {
        circuit_broken: Some(false),
        has_enough_samples: Some(true),
        has_override_samples: Some(true),
        override_worse_than_builtin: Some(false),
        below_target: Some(false),
        override_ready_to_graduate: Some(true),
        recommendation: EvolutionRecommendation::ReadyToGraduateToSource,
        reason: "override_meets_target_and_sample_gate",
    },
    HotOverrideRecommendationRule {
        circuit_broken: Some(false),
        has_enough_samples: Some(true),
        has_override_samples: Some(true),
        override_worse_than_builtin: Some(false),
        below_target: Some(false),
        override_ready_to_graduate: Some(false),
        recommendation: EvolutionRecommendation::Healthy,
        reason: "override_healthy_observing_more",
    },
    HotOverrideRecommendationRule {
        circuit_broken: Some(false),
        has_enough_samples: Some(true),
        has_override_samples: Some(false),
        override_worse_than_builtin: None,
        below_target: Some(false),
        override_ready_to_graduate: None,
        recommendation: EvolutionRecommendation::Healthy,
        reason: "builtin_meets_target_success_rate",
    },
];

pub fn validate_override_slug(raw: &str) -> Result<(), String> {
    let id = raw.trim();
    if id.is_empty() {
        return Err("override id cannot be empty".to_string());
    }
    if id.len() > MAX_OVERRIDE_SLUG_LEN {
        return Err(format!("override id exceeds {MAX_OVERRIDE_SLUG_LEN} chars"));
    }
    if id.contains("..") || id.contains('/') || id.contains('\\') || id.starts_with('.') {
        return Err(format!("override id `{id}` contains forbidden path characters"));
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(format!(
            "override id `{id}` must contain only [a-z0-9._-]"
        ));
    }
    Ok(())
}

pub fn validate_relative_override_path(rel: &str) -> Result<(), String> {
    let p = rel.trim();
    if p.is_empty() {
        return Err("relative override path cannot be empty".to_string());
    }
    if p.starts_with('/') || p.starts_with('\\') || p.contains('\\') || p.contains('\0') {
        return Err(format!("relative override path `{p}` must be POSIX relative"));
    }
    for part in p.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(format!("relative override path `{p}` contains invalid segment"));
        }
    }
    Ok(())
}

pub fn validate_hot_tool_manifest(m: &HotToolManifest) -> Result<(), String> {
    validate_relative_override_path(&m.entrypoint)?;
    if !(100..=60_000).contains(&m.timeout_ms) {
        return Err(format!(
            "hot tool manifest timeoutMs={} must be in 100..=60000",
            m.timeout_ms
        ));
    }
    Ok(())
}

fn compute_source_stats(records: &[&OverrideTelemetryRecord]) -> SourceTelemetryStats {
    if records.is_empty() {
        return SourceTelemetryStats::default();
    }
    let total = records.len() as u64;
    let ok = records.iter().filter(|r| r.ok).count() as u64;
    let fail = total.saturating_sub(ok);
    let success_rate_pct = (ok * 100) / total;
    let sum_lat: u64 = records.iter().map(|r| r.latency_ms).sum();
    let avg_latency_ms = sum_lat / total;
    let mut lats: Vec<u64> = records.iter().map(|r| r.latency_ms).collect();
    lats.sort_unstable();
    let p50_idx = (lats.len().saturating_sub(1)) * 50 / 100;
    let p95_idx = (lats.len().saturating_sub(1)) * 95 / 100;
    SourceTelemetryStats {
        total,
        ok,
        fail,
        success_rate_pct,
        avg_latency_ms,
        p50_latency_ms: lats[p50_idx],
        p95_latency_ms: lats[p95_idx],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TelemetryThresholds {
    pub min_samples: u64,
    pub target_success_rate_pct: u64,
    pub circuit_broken: bool,
    pub max_failure_samples: usize,
}

pub fn aggregate_telemetry_records(
    records: &[OverrideTelemetryRecord],
    kind: HotOverrideKind,
    id: &str,
    since_ms: u64,
    thresholds: TelemetryThresholds,
) -> TargetTelemetrySummary {
    let TelemetryThresholds {
        min_samples,
        target_success_rate_pct,
        circuit_broken,
        max_failure_samples,
    } = thresholds;
    let filtered: Vec<&OverrideTelemetryRecord> = records
        .iter()
        .filter(|r| r.kind == kind && r.id == id && r.ts_ms >= since_ms)
        .collect();
    let override_recs: Vec<&OverrideTelemetryRecord> = filtered
        .iter()
        .copied()
        .filter(|r| r.source != "builtin")
        .collect();
    let builtin_recs: Vec<&OverrideTelemetryRecord> = filtered
        .iter()
        .copied()
        .filter(|r| r.source == "builtin")
        .collect();

    let overall = compute_source_stats(&filtered);
    let override_stats = compute_source_stats(&override_recs);
    let builtin_stats = compute_source_stats(&builtin_recs);

    let mut err_counts: BTreeMap<String, u64> = BTreeMap::new();
    for r in filtered.iter().filter(|r| !r.ok) {
        let sig = r
            .error
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown_error");
        let clipped: String = sig.chars().take(120).collect();
        *err_counts.entry(clipped).or_insert(0) += 1;
    }
    let mut top_errors: Vec<(String, u64)> = err_counts.into_iter().collect();
    top_errors.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    top_errors.truncate(10);

    let mut recent_failures: Vec<OverrideTelemetryRecord> = filtered
        .iter()
        .filter(|r| !r.ok)
        .map(|r| (*r).clone())
        .collect();
    recent_failures.sort_by(|a, b| b.ts_ms.cmp(&a.ts_ms));
    recent_failures.truncate(max_failure_samples);

    let effective_min = min_samples.max(1);
    let has_enough_samples = overall.total >= effective_min;
    let has_override_samples = override_stats.total > 0;
    let override_worse_than_builtin = has_override_samples
        && builtin_stats.total >= effective_min
        && override_stats.total >= effective_min
        && override_stats.success_rate_pct + 5 < builtin_stats.success_rate_pct;
    let below_target = if has_override_samples {
        override_stats.success_rate_pct < target_success_rate_pct
    } else {
        overall.success_rate_pct < target_success_rate_pct
    };
    let override_ready_to_graduate = has_override_samples
        && override_stats.total >= effective_min
        && override_stats.success_rate_pct >= target_success_rate_pct;

    let rule = appsdk_table_engine::find_rule(HOT_OVERRIDE_RECOMMENDATION_TABLE, |r| {
        r.circuit_broken.is_none_or(|v| v == circuit_broken)
            && r.has_enough_samples.is_none_or(|v| v == has_enough_samples)
            && r.has_override_samples.is_none_or(|v| v == has_override_samples)
            && r.override_worse_than_builtin
                .is_none_or(|v| v == override_worse_than_builtin)
            && r.below_target.is_none_or(|v| v == below_target)
            && r.override_ready_to_graduate
                .is_none_or(|v| v == override_ready_to_graduate)
    })
    .ok()
    .flatten();

    let (recommendation, recommendation_reason) = match rule {
        Some(r) => (r.recommendation, r.reason.to_string()),
        None => (
            EvolutionRecommendation::KeepObserving,
            "no_matching_recommendation_rule".to_string(),
        ),
    };

    TargetTelemetrySummary {
        kind,
        id: id.to_string(),
        total: overall.total,
        ok: overall.ok,
        fail: overall.fail,
        success_rate_pct: overall.success_rate_pct,
        avg_latency_ms: overall.avg_latency_ms,
        p50_latency_ms: overall.p50_latency_ms,
        p95_latency_ms: overall.p95_latency_ms,
        override_stats,
        builtin_stats,
        top_errors,
        recent_failures,
        recommendation,
        recommendation_reason,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotOverrideTechMasterScopeVerdict {
    Allow,
    DenyForeignRolePrompt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotOverrideTechMasterScopeRule {
    pub kind: HotOverrideKind,
    pub is_tech_master_target: Option<bool>,
    pub verdict: HotOverrideTechMasterScopeVerdict,
}

// @table:decisions object=HotOverrideTechMasterScope module=hot_override_fsm_op
pub const HOT_OVERRIDE_TECH_MASTER_TARGET_SCOPE_TABLE: &[HotOverrideTechMasterScopeRule] = &[
    HotOverrideTechMasterScopeRule {
        kind: HotOverrideKind::Prompt,
        is_tech_master_target: Some(true),
        verdict: HotOverrideTechMasterScopeVerdict::Allow,
    },
    HotOverrideTechMasterScopeRule {
        kind: HotOverrideKind::Prompt,
        is_tech_master_target: Some(false),
        verdict: HotOverrideTechMasterScopeVerdict::DenyForeignRolePrompt,
    },
    HotOverrideTechMasterScopeRule {
        kind: HotOverrideKind::Skill,
        is_tech_master_target: None,
        verdict: HotOverrideTechMasterScopeVerdict::Allow,
    },
    HotOverrideTechMasterScopeRule {
        kind: HotOverrideKind::Tool,
        is_tech_master_target: None,
        verdict: HotOverrideTechMasterScopeVerdict::Allow,
    },
];

/// Enforces that TechMaster can only override its own `tech_master` prompt, never other roles.
pub fn evaluate_tech_master_override_target_scope(
    kind: HotOverrideKind,
    target_id: &str,
) -> Result<(), String> {
    let trimmed = target_id.trim();
    let is_tech_master_target = trimmed == "tech_master";
    let matched = appsdk_table_engine::find_rule(
        HOT_OVERRIDE_TECH_MASTER_TARGET_SCOPE_TABLE,
        |r| r.kind == kind && r.is_tech_master_target.is_none_or(|b| b == is_tech_master_target),
    )
    .expect("HOT_OVERRIDE_TECH_MASTER_TARGET_SCOPE_TABLE must stay conflict-free")
    .expect("HOT_OVERRIDE_TECH_MASTER_TARGET_SCOPE_TABLE must be exhaustive");
    match matched.verdict {
        HotOverrideTechMasterScopeVerdict::Allow => Ok(()),
        HotOverrideTechMasterScopeVerdict::DenyForeignRolePrompt => Err(format!(
            "隔离门禁拒绝：TechMaster 仅允许覆盖自身 prompt（id=\"tech_master\"），严禁修改其他角色 `{trimmed}` 的系统提示词。"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hot_override_fsm_and_fallback_table_enforce_circuit_breaker() {
        let s1 = evaluate_hot_override_transition(HotOverrideStatus::Disabled, HotOverrideOp::Activate).unwrap();
        assert_eq!(s1, HotOverrideStatus::Active);
        let s2 = evaluate_hot_override_transition(s1, HotOverrideOp::TripCircuit).unwrap();
        assert_eq!(s2, HotOverrideStatus::CircuitBroken);
        assert!(evaluate_hot_override_transition(HotOverrideStatus::Disabled, HotOverrideOp::Confirm).is_err());

        // Healthy active -> UseHotOverride
        assert_eq!(
            evaluate_hot_override_fallback(true, true, HotOverrideStatus::Active, true, 0).0,
            HotOverrideFallbackDecision::UseHotOverride
        );
        // Missing -> FallbackToBuiltin
        assert_eq!(
            evaluate_hot_override_fallback(false, true, HotOverrideStatus::Active, true, 0),
            (HotOverrideFallbackDecision::FallbackToBuiltin, "override_missing")
        );
        // 3 consecutive failures -> FallbackToBuiltin
        assert_eq!(
            evaluate_hot_override_fallback(true, true, HotOverrideStatus::Active, true, 3),
            (
                HotOverrideFallbackDecision::FallbackToBuiltin,
                "consecutive_failure_circuit_tripped"
            )
        );
        // CircuitBroken status -> FallbackToBuiltin
        assert_eq!(
            evaluate_hot_override_fallback(true, true, HotOverrideStatus::CircuitBroken, true, 0),
            (HotOverrideFallbackDecision::FallbackToBuiltin, "status_circuit_broken")
        );
    }

    #[test]
    fn slug_and_manifest_validation_reject_traversal() {
        assert!(validate_override_slug("web-search").is_ok());
        assert!(validate_override_slug("remote.exec").is_ok());
        assert!(validate_override_slug("../evil").is_err());
        assert!(validate_override_slug("a/b").is_err());
        assert!(validate_override_slug("UpperCase").is_err());

        assert!(validate_hot_tool_manifest(&HotToolManifest {
            entrypoint: "run.sh".into(),
            args: vec![],
            timeout_ms: 5_000,
            allow_builtin_fallback: true,
            description: None,
        })
        .is_ok());
        assert!(validate_hot_tool_manifest(&HotToolManifest {
            entrypoint: "../escape.sh".into(),
            args: vec![],
            timeout_ms: 5_000,
            allow_builtin_fallback: true,
            description: None,
        })
        .is_err());
        assert!(validate_hot_tool_manifest(&HotToolManifest {
            entrypoint: "run.sh".into(),
            args: vec![],
            timeout_ms: 10,
            allow_builtin_fallback: true,
            description: None,
        })
        .is_err());
    }

    #[test]
    fn tech_master_override_target_scope_allows_self_prompt_and_denies_foreign_roles() {
        assert!(evaluate_tech_master_override_target_scope(HotOverrideKind::Prompt, "tech_master").is_ok());
        for other in ["explicit", "ceo", "implicit", "patrol", "memory", "auditor"] {
            let err = evaluate_tech_master_override_target_scope(HotOverrideKind::Prompt, other)
                .expect_err("foreign role prompt must be denied");
            assert!(err.contains("tech_master") && err.contains(other));
        }
        for id in ["web-search", "custom-skill"] {
            assert!(evaluate_tech_master_override_target_scope(HotOverrideKind::Skill, id).is_ok());
        }
        for id in ["exec_command", "remote.exec"] {
            assert!(evaluate_tech_master_override_target_scope(HotOverrideKind::Tool, id).is_ok());
        }
    }

    #[test]
    fn telemetry_aggregator_computes_percentiles_and_recommendations() {
        let mk = |ts, source: &str, ok, lat, err: Option<&str>| OverrideTelemetryRecord {
            ts_ms: ts,
            kind: HotOverrideKind::Skill,
            id: "web-search".into(),
            source: source.into(),
            task_id: None,
            role: Some("tech_master".into()),
            ok,
            latency_ms: lat,
            error: err.map(ToString::to_string),
            detail: None,
        };

        // Case 1: builtin below target -> NeedsImprovement
        let builtin_low = vec![
            mk(100, "builtin", true, 200, None),
            mk(101, "builtin", false, 500, Some("timeout")),
            mk(102, "builtin", false, 450, Some("timeout")),
            mk(103, "builtin", true, 300, None),
            mk(104, "builtin", false, 600, Some("403")),
        ];
        let s_low = aggregate_telemetry_records(&builtin_low, HotOverrideKind::Skill, "web-search", 0, TelemetryThresholds { min_samples: 5, target_success_rate_pct: 85, circuit_broken: false, max_failure_samples: 10 });
        assert_eq!(s_low.success_rate_pct, 40);
        assert_eq!(s_low.p50_latency_ms, 450);
        assert_eq!(s_low.top_errors[0], ("timeout".to_string(), 2));
        assert_eq!(s_low.recommendation, EvolutionRecommendation::NeedsImprovement);

        // Case 2: override meets target & sample gate -> ReadyToGraduateToSource
        let ov_good = vec![
            mk(200, "override:v0001", true, 120, None),
            mk(201, "override:v0001", true, 140, None),
            mk(202, "override:v0001", true, 130, None),
            mk(203, "override:v0001", true, 150, None),
            mk(204, "override:v0001", true, 110, None),
        ];
        let s_good = aggregate_telemetry_records(&ov_good, HotOverrideKind::Skill, "web-search", 0, TelemetryThresholds { min_samples: 5, target_success_rate_pct: 85, circuit_broken: false, max_failure_samples: 10 });
        assert_eq!(s_good.override_stats.success_rate_pct, 100);
        assert_eq!(s_good.recommendation, EvolutionRecommendation::ReadyToGraduateToSource);

        // Case 3: override worse than builtin -> AutoRollbackRecommended
        let mut mixed = vec![
            mk(300, "builtin", true, 100, None),
            mk(301, "builtin", true, 100, None),
            mk(302, "builtin", true, 100, None),
            mk(303, "builtin", true, 100, None),
            mk(304, "builtin", true, 100, None),
        ];
        mixed.extend([
            mk(310, "override:v0002", true, 100, None),
            mk(311, "override:v0002", false, 200, Some("bad")),
            mk(312, "override:v0002", false, 200, Some("bad")),
            mk(313, "override:v0002", true, 100, None),
            mk(314, "override:v0002", false, 200, Some("bad")),
        ]);
        let s_bad = aggregate_telemetry_records(&mixed, HotOverrideKind::Skill, "web-search", 0, TelemetryThresholds { min_samples: 5, target_success_rate_pct: 85, circuit_broken: false, max_failure_samples: 10 });
        assert_eq!(s_bad.recommendation, EvolutionRecommendation::AutoRollbackRecommended);
    }
}
