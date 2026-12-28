// @chip:circuit-pure
// @evolution:slow-bedrock
//! Pure zero-IO ontology-bound FSM and decision tables for dynamic plugin lifecycle,
//! risk-tiered promotion authority, observation verdict, and project-scoped rehearsal routing.

use super::table_engine::{
    declare_ontology_transitions, ontology_enabled_operations, ontology_evaluate_transition,
    ontology_is_op_enabled, TransitionRule,
};
use super::EnabledOp;
use ha_types::{
    PluginKind, PluginLifecycleStatus, PluginManifest, PluginRiskTier, PluginTransport,
    RehearsalReceipt,
};
use pipeline_runtime::operators::flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT};
use pipeline_runtime::operators::mux::mux2;
use serde::{Deserialize, Serialize};

pub const DEFAULT_PLUGIN_CIRCUIT_BREAKER_THRESHOLD: u32 = 3;
pub const DEFAULT_PLUGIN_OBSERVATION_WINDOW_MS: u64 = 300_000;
pub const MAX_PLUGIN_ID_LEN: usize = 64;
pub const MAX_PLUGIN_VERSION_LEN: usize = 64;

/// Discrete lifecycle operations admitted by `PLUGIN_LIFECYCLE_TRANSITIONS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PluginLifecycleOp {
    BeginRehearsal,
    RehearsalPassed,
    RehearsalFailed,
    Promote,
    DrainCompleted,
    ConfirmLkg,
    Rollback,
    TripCircuit,
    Quarantine,
}

pub const ALL_PLUGIN_LIFECYCLE_OPS: &[PluginLifecycleOp] = &[
    PluginLifecycleOp::BeginRehearsal,
    PluginLifecycleOp::RehearsalPassed,
    PluginLifecycleOp::RehearsalFailed,
    PluginLifecycleOp::Promote,
    PluginLifecycleOp::DrainCompleted,
    PluginLifecycleOp::ConfirmLkg,
    PluginLifecycleOp::Rollback,
    PluginLifecycleOp::TripCircuit,
    PluginLifecycleOp::Quarantine,
];

/// Risk-tiered promotion gate outcome from `PLUGIN_PROMOTION_AUTHORITY_TABLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PluginPromotionDecision {
    AutoPromote,
    RequiresHumanApproval,
    RejectMissingRehearsal,
}

/// Post-promotion observation outcome from `PLUGIN_OBSERVATION_VERDICT_TABLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PluginObservationVerdict {
    AutoRollbackToLkg,
    PromoteToLkg,
    ContinueObserving,
}

/// Project-scoped slot routing target from `PLUGIN_ROUTING_DECISION_TABLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PluginRouteTarget {
    RehearsalCandidate,
    ActiveSlot,
    FailClosedUnavailable,
}

// @table:transitions object=DynamicPlugin module=plugin_lifecycle_fsm_op initial=Staged
pub(crate) const PLUGIN_LIFECYCLE_TRANSITIONS: &[TransitionRule<
    PluginLifecycleStatus,
    PluginLifecycleOp,
>] = &[
    TransitionRule::new(
        PluginLifecycleStatus::Staged,
        PluginLifecycleOp::BeginRehearsal,
        PluginLifecycleStatus::Rehearsing,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::Staged,
        PluginLifecycleOp::Quarantine,
        PluginLifecycleStatus::Quarantined,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::Rehearsing,
        PluginLifecycleOp::RehearsalPassed,
        PluginLifecycleStatus::ReadyToPromote,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::Rehearsing,
        PluginLifecycleOp::RehearsalFailed,
        PluginLifecycleStatus::RolledBack,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::Rehearsing,
        PluginLifecycleOp::Quarantine,
        PluginLifecycleStatus::Quarantined,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::ReadyToPromote,
        PluginLifecycleOp::Promote,
        PluginLifecycleStatus::Draining,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::ReadyToPromote,
        PluginLifecycleOp::BeginRehearsal,
        PluginLifecycleStatus::Rehearsing,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::ReadyToPromote,
        PluginLifecycleOp::Rollback,
        PluginLifecycleStatus::RolledBack,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::ReadyToPromote,
        PluginLifecycleOp::Quarantine,
        PluginLifecycleStatus::Quarantined,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::Draining,
        PluginLifecycleOp::DrainCompleted,
        PluginLifecycleStatus::Observing,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::Draining,
        PluginLifecycleOp::Rollback,
        PluginLifecycleStatus::RolledBack,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::Draining,
        PluginLifecycleOp::TripCircuit,
        PluginLifecycleStatus::RolledBack,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::Draining,
        PluginLifecycleOp::Quarantine,
        PluginLifecycleStatus::Quarantined,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::Observing,
        PluginLifecycleOp::ConfirmLkg,
        PluginLifecycleStatus::Lkg,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::Observing,
        PluginLifecycleOp::TripCircuit,
        PluginLifecycleStatus::RolledBack,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::Observing,
        PluginLifecycleOp::Rollback,
        PluginLifecycleStatus::RolledBack,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::Observing,
        PluginLifecycleOp::Quarantine,
        PluginLifecycleStatus::Quarantined,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::Lkg,
        PluginLifecycleOp::BeginRehearsal,
        PluginLifecycleStatus::Rehearsing,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::Lkg,
        PluginLifecycleOp::Rollback,
        PluginLifecycleStatus::RolledBack,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::Lkg,
        PluginLifecycleOp::TripCircuit,
        PluginLifecycleStatus::RolledBack,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::Lkg,
        PluginLifecycleOp::Quarantine,
        PluginLifecycleStatus::Quarantined,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::RolledBack,
        PluginLifecycleOp::BeginRehearsal,
        PluginLifecycleStatus::Rehearsing,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::RolledBack,
        PluginLifecycleOp::Quarantine,
        PluginLifecycleStatus::Quarantined,
    ),
    TransitionRule::new(
        PluginLifecycleStatus::Quarantined,
        PluginLifecycleOp::BeginRehearsal,
        PluginLifecycleStatus::Rehearsing,
    ),
];

declare_ontology_transitions!(
    pub(crate) fn plugin_lifecycle_transitions(
        "DynamicPlugin",
        PLUGIN_LIFECYCLE_TRANSITIONS: TransitionRule<PluginLifecycleStatus, PluginLifecycleOp>
    )
);

pub fn evaluate_plugin_lifecycle_transition(
    status: PluginLifecycleStatus,
    op: PluginLifecycleOp,
) -> Result<PluginLifecycleStatus, String> {
    ontology_evaluate_transition(
        plugin_lifecycle_transitions(),
        status,
        op,
        &(),
        |_, _| "invalid DynamicPlugin transition",
    )
}

pub fn enabled_plugin_lifecycle_operations(
    status: PluginLifecycleStatus,
) -> Vec<EnabledOp<PluginLifecycleOp>> {
    ontology_enabled_operations(
        plugin_lifecycle_transitions(),
        status,
        ALL_PLUGIN_LIFECYCLE_OPS,
        &(),
        |_, _| "operation not enabled in current DynamicPlugin state",
    )
}

pub fn is_plugin_lifecycle_op_enabled(
    status: PluginLifecycleStatus,
    op: PluginLifecycleOp,
) -> bool {
    ontology_is_op_enabled(plugin_lifecycle_transitions(), status, op, &())
}

// @table:decisions id=plugin_lifecycle_fsm_op.promotion_authority object=DynamicPlugin hit=unique
// Fact vector: [receipt_valid, is_low_risk, human_confirmed, gate1_auto_promote_opted_in]
pub const PLUGIN_PROMOTION_AUTHORITY_TABLE: &[FlagRow<PluginPromotionDecision, 4>] = &[
    FlagRow {
        when: [NOT, ANY, ANY, ANY],
        out: PluginPromotionDecision::RejectMissingRehearsal,
    },
    FlagRow {
        when: [IS, ANY, IS, ANY],
        out: PluginPromotionDecision::AutoPromote,
    },
    FlagRow {
        when: [IS, IS, NOT, IS],
        out: PluginPromotionDecision::AutoPromote,
    },
    FlagRow {
        when: [IS, IS, NOT, NOT],
        out: PluginPromotionDecision::RequiresHumanApproval,
    },
    FlagRow {
        when: [IS, NOT, NOT, ANY],
        out: PluginPromotionDecision::RequiresHumanApproval,
    },
];

/// Evaluates Gate 2 plugin promotion authority using risk tier, verified rehearsal receipt,
/// explicit Gate 2 human confirmation, and Gate 1 `autoPromoteLowRisk` opt-in.
pub fn evaluate_plugin_promotion_authority_with_gate1(
    risk_tier: PluginRiskTier,
    has_verified_receipt: bool,
    human_confirmed: bool,
    gate1_auto_promote_opted_in: bool,
) -> PluginPromotionDecision {
    let is_low_risk = risk_tier == PluginRiskTier::Low;
    FlagRowPolicy {
        rules: PLUGIN_PROMOTION_AUTHORITY_TABLE,
    }
    .decide([
        has_verified_receipt,
        is_low_risk,
        human_confirmed,
        gate1_auto_promote_opted_in,
    ])
    .expect("exhaustive unique PLUGIN_PROMOTION_AUTHORITY_TABLE")
}

/// Backward-compatible wrapper defaulting `gate1_auto_promote_opted_in = false` for strict safety.
pub fn evaluate_plugin_promotion_authority(
    receipt_valid: bool,
    is_high_risk_or_kernel: bool,
    human_confirmed: bool,
) -> PluginPromotionDecision {
    let risk_tier = mux2(
        is_high_risk_or_kernel,
        PluginRiskTier::High,
        PluginRiskTier::Low,
    );
    evaluate_plugin_promotion_authority_with_gate1(
        risk_tier,
        receipt_valid,
        human_confirmed,
        false,
    )
}

// @table:decisions id=plugin_lifecycle_fsm_op.observation_verdict object=DynamicPlugin hit=unique
// Fact vector: [circuit_tripped, window_elapsed, has_errors]
pub const PLUGIN_OBSERVATION_VERDICT_TABLE: &[FlagRow<PluginObservationVerdict, 3>] = &[
    FlagRow {
        when: [IS, ANY, ANY],
        out: PluginObservationVerdict::AutoRollbackToLkg,
    },
    FlagRow {
        when: [NOT, IS, NOT],
        out: PluginObservationVerdict::PromoteToLkg,
    },
    FlagRow {
        when: [NOT, IS, IS],
        out: PluginObservationVerdict::AutoRollbackToLkg,
    },
    FlagRow {
        when: [NOT, NOT, ANY],
        out: PluginObservationVerdict::ContinueObserving,
    },
];

pub fn evaluate_plugin_observation_verdict(
    circuit_tripped: bool,
    window_elapsed: bool,
    has_errors: bool,
) -> PluginObservationVerdict {
    FlagRowPolicy {
        rules: PLUGIN_OBSERVATION_VERDICT_TABLE,
    }
    .decide([circuit_tripped, window_elapsed, has_errors])
    .expect("exhaustive unique PLUGIN_OBSERVATION_VERDICT_TABLE")
}

// @table:decisions id=plugin_lifecycle_fsm_op.routing_decision object=DynamicPlugin hit=unique
// Fact vector: [has_rehearsal_route, candidate_healthy, active_healthy]
pub const PLUGIN_ROUTING_DECISION_TABLE: &[FlagRow<PluginRouteTarget, 3>] = &[
    FlagRow {
        when: [IS, IS, ANY],
        out: PluginRouteTarget::RehearsalCandidate,
    },
    FlagRow {
        when: [IS, NOT, ANY],
        out: PluginRouteTarget::FailClosedUnavailable,
    },
    FlagRow {
        when: [NOT, ANY, IS],
        out: PluginRouteTarget::ActiveSlot,
    },
    FlagRow {
        when: [NOT, ANY, NOT],
        out: PluginRouteTarget::FailClosedUnavailable,
    },
];

pub fn evaluate_plugin_routing_decision(
    has_rehearsal_route: bool,
    candidate_healthy: bool,
    active_healthy: bool,
) -> PluginRouteTarget {
    FlagRowPolicy {
        rules: PLUGIN_ROUTING_DECISION_TABLE,
    }
    .decide([has_rehearsal_route, candidate_healthy, active_healthy])
    .expect("exhaustive unique PLUGIN_ROUTING_DECISION_TABLE")
}

// @table:decisions id=plugin_lifecycle_fsm_op.default_risk_tier object=PluginDefaultRiskTier hit=unique
pub const PLUGIN_DEFAULT_RISK_TIER_TABLE: &[(PluginKind, PluginRiskTier)] = &[
    (PluginKind::EdgeGateway, PluginRiskTier::High),
    (PluginKind::ExecutionBackend, PluginRiskTier::Medium),
    (PluginKind::Tool, PluginRiskTier::Medium),
    (PluginKind::Patrol, PluginRiskTier::Medium),
    (PluginKind::WasmOperator, PluginRiskTier::Low),
    (PluginKind::Skill, PluginRiskTier::Low),
    (PluginKind::Prompt, PluginRiskTier::Low),
];

pub fn default_risk_tier_for_kind(kind: PluginKind) -> PluginRiskTier {
    pipeline_runtime::operators::lut::lookup_value(PLUGIN_DEFAULT_RISK_TIER_TABLE, &kind)
        .expect("unique PLUGIN_DEFAULT_RISK_TIER_TABLE")
        .expect("exhaustive PLUGIN_DEFAULT_RISK_TIER_TABLE")
}

// @table:decisions id=plugin_lifecycle_fsm_op.risk_tier_human_gate object=PluginRiskHumanGate hit=unique
pub const PLUGIN_RISK_HUMAN_GATE_TABLE: &[(PluginRiskTier, bool)] = &[
    (PluginRiskTier::Low, false),
    (PluginRiskTier::Medium, false),
    (PluginRiskTier::High, true),
    (PluginRiskTier::Kernel, true),
];

pub fn is_risk_tier_high_or_kernel(risk_tier: PluginRiskTier) -> bool {
    pipeline_runtime::operators::lut::lookup_value(PLUGIN_RISK_HUMAN_GATE_TABLE, &risk_tier)
        .expect("unique PLUGIN_RISK_HUMAN_GATE_TABLE")
        .expect("exhaustive PLUGIN_RISK_HUMAN_GATE_TABLE")
}

// @table:decisions id=plugin_lifecycle_fsm_op.transport_is_sidecar object=PluginTransportIsSidecar hit=unique
pub const PLUGIN_TRANSPORT_IS_SIDECAR_TABLE: &[(PluginTransport, bool)] = &[
    (PluginTransport::SidecarUds, true),
    (PluginTransport::SidecarStdio, true),
    (PluginTransport::DeclarativeBundle, false),
    (PluginTransport::WasmSandbox, false),
];

pub fn is_sidecar_transport(transport: PluginTransport) -> bool {
    pipeline_runtime::operators::lut::lookup_value(PLUGIN_TRANSPORT_IS_SIDECAR_TABLE, &transport)
        .expect("unique PLUGIN_TRANSPORT_IS_SIDECAR_TABLE")
        .expect("exhaustive PLUGIN_TRANSPORT_IS_SIDECAR_TABLE")
}

// @table:decisions id=plugin_lifecycle_fsm_op.kind_transport_compat object=PluginKindTransportCompat hit=unique
pub const PLUGIN_KIND_TRANSPORT_COMPAT_TABLE: &[((PluginKind, PluginTransport), bool)] = &[
    ((PluginKind::ExecutionBackend, PluginTransport::SidecarUds), true),
    ((PluginKind::ExecutionBackend, PluginTransport::SidecarStdio), true),
    ((PluginKind::EdgeGateway, PluginTransport::SidecarUds), true),
    ((PluginKind::EdgeGateway, PluginTransport::SidecarStdio), true),
    ((PluginKind::Tool, PluginTransport::SidecarUds), true),
    ((PluginKind::Tool, PluginTransport::SidecarStdio), true),
    ((PluginKind::Patrol, PluginTransport::SidecarUds), true),
    ((PluginKind::Patrol, PluginTransport::SidecarStdio), true),
    ((PluginKind::Skill, PluginTransport::DeclarativeBundle), true),
    ((PluginKind::Prompt, PluginTransport::DeclarativeBundle), true),
    ((PluginKind::WasmOperator, PluginTransport::WasmSandbox), true),
];

pub fn is_kind_transport_compatible(kind: PluginKind, transport: PluginTransport) -> bool {
    pipeline_runtime::operators::lut::lookup_value(
        PLUGIN_KIND_TRANSPORT_COMPAT_TABLE,
        &(kind, transport),
    )
    .expect("unique PLUGIN_KIND_TRANSPORT_COMPAT_TABLE")
    .unwrap_or(false)
}

/// Validates a version-bound `RehearsalReceipt` deterministically without model self-grading.
pub fn is_rehearsal_receipt_valid(
    receipt: &RehearsalReceipt,
    plugin_id: &str,
    version: &str,
) -> bool {
    let expected_project_id = format!("rehearsal:{plugin_id}:{version}");
    receipt.plugin_id == plugin_id
        && receipt.version == version
        && !receipt.receipt_id.trim().is_empty()
        && receipt.rehearsal_project_id == expected_project_id
        && !receipt.rehearsal_task_id.trim().is_empty()
        && receipt.deterministic_checks_passed
        && receipt.e2e_task_passed
        && receipt.crash_count == 0
        && receipt.error_count == 0
}

fn is_safe_plugin_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= MAX_PLUGIN_ID_LEN
        && !raw.contains("..")
        && raw.as_bytes()[0].is_ascii_lowercase().then_some(true).unwrap_or(raw.as_bytes()[0].is_ascii_digit())
        && raw
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'))
}

fn is_safe_plugin_version(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= MAX_PLUGIN_VERSION_LEN
        && !raw.contains("..")
        && !raw.starts_with('.')
        && !raw.starts_with('-')
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
}

type ManifestCheckFn = fn(&PluginManifest) -> Option<String>;

const PLUGIN_MANIFEST_VALIDATORS: &[ManifestCheckFn] = &[
    |m| {
        (!is_safe_plugin_id(&m.plugin_id))
            .then(|| format!("invalid plugin_id: '{}'", m.plugin_id))
    },
    |m| {
        (!is_safe_plugin_version(&m.version))
            .then(|| format!("invalid plugin version: '{}'", m.version))
    },
    |m| {
        (m.protocol_version != ha_types::PLUGIN_PROTOCOL_VERSION).then(|| {
            format!(
                "unsupported plugin protocolVersion {} (expected {})",
                m.protocol_version,
                ha_types::PLUGIN_PROTOCOL_VERSION
            )
        })
    },
    |m| {
        (m.entrypoint.trim().is_empty()
            || m.entrypoint.contains("..")
            || m.entrypoint.contains('\0'))
        .then(|| format!("invalid plugin entrypoint: '{}'", m.entrypoint))
    },
    |m| {
        (!is_kind_transport_compatible(m.kind, m.transport)).then(|| {
            format!(
                "incompatible plugin kind {:?} and transport {:?}",
                m.kind, m.transport
            )
        })
    },
    |m| {
        (!(100..=300_000).contains(&m.drain_timeout_ms)).then(|| {
            format!(
                "plugin drain_timeout_ms {} out of range 100..=300000",
                m.drain_timeout_ms
            )
        })
    },
    |m| {
        (!(100..=60_000).contains(&m.health_timeout_ms)).then(|| {
            format!(
                "plugin health_timeout_ms {} out of range 100..=60000",
                m.health_timeout_ms
            )
        })
    },
    |m| {
        let min_risk_tier = default_risk_tier_for_kind(m.kind);
        (m.risk_tier < min_risk_tier).then(|| {
            format!(
                "plugin {:?} riskTier {:?} is below required floor {:?}",
                m.kind, m.risk_tier, min_risk_tier
            )
        })
    },
    |m| {
        let mode = m
            .external_channel_rehearsal_mode
            .as_deref()
            .unwrap_or("")
            .trim();
        let invalid_edge_mode = m.kind == PluginKind::EdgeGateway
            && !matches!(mode, "loopback_mock" | "dry_run_sink");
        invalid_edge_mode.then(|| {
            format!(
                "EdgeGateway plugin must declare externalChannelRehearsalMode in [\"loopback_mock\", \"dry_run_sink\"], got '{mode}'"
            )
        })
    },
];

/// Single-owner lifecycle initializer when registering a trusted baseline bundle into LKG.
pub fn seed_trusted_lkg_status(status: &mut PluginLifecycleStatus) {
    *status = PluginLifecycleStatus::Lkg;
}

/// Validates structural invariants of a `PluginManifest` before staging or spawning.
pub fn validate_plugin_manifest(manifest: &PluginManifest) -> Result<(), String> {
    appsdk_table_engine::decide(
        PLUGIN_MANIFEST_VALIDATORS,
        appsdk_table_engine::Mode::Ordered,
        |check| check(manifest).is_some(),
        |check| Ok(check(manifest).unwrap_or_default()),
    )
    .ok()
    .and_then(|v| v.into_iter().next())
    .map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::{
        DEFAULT_PLUGIN_DRAIN_TIMEOUT_MS, DEFAULT_PLUGIN_HEALTH_TIMEOUT_MS, PLUGIN_PROTOCOL_VERSION,
    };

    fn sample_manifest(kind: PluginKind) -> PluginManifest {
        PluginManifest {
            plugin_id: "sample-plugin".to_string(),
            version: "1.0.0".to_string(),
            kind,
            risk_tier: default_risk_tier_for_kind(kind),
            transport: PluginTransport::SidecarStdio,
            entrypoint: "bin/plugin".to_string(),
            args: Vec::new(),
            capabilities: vec!["health".to_string()],
            rehearsal_smoke_directive: None,
            external_channel_rehearsal_mode: if kind == PluginKind::EdgeGateway {
                Some("loopback_mock".to_string())
            } else {
                None
            },
            drain_timeout_ms: DEFAULT_PLUGIN_DRAIN_TIMEOUT_MS,
            health_timeout_ms: DEFAULT_PLUGIN_HEALTH_TIMEOUT_MS,
            protocol_version: PLUGIN_PROTOCOL_VERSION,
        }
    }

    #[test]
    fn lifecycle_fsm_admits_happy_path_and_rejects_skip() {
        assert!(evaluate_plugin_lifecycle_transition(
            PluginLifecycleStatus::Staged,
            PluginLifecycleOp::Promote,
        )
        .is_err());

        let s = evaluate_plugin_lifecycle_transition(
            PluginLifecycleStatus::Staged,
            PluginLifecycleOp::BeginRehearsal,
        )
        .unwrap();
        assert_eq!(s, PluginLifecycleStatus::Rehearsing);
        let s = evaluate_plugin_lifecycle_transition(s, PluginLifecycleOp::RehearsalPassed).unwrap();
        assert_eq!(s, PluginLifecycleStatus::ReadyToPromote);
        let s = evaluate_plugin_lifecycle_transition(s, PluginLifecycleOp::Promote).unwrap();
        assert_eq!(s, PluginLifecycleStatus::Draining);
        let s = evaluate_plugin_lifecycle_transition(s, PluginLifecycleOp::DrainCompleted).unwrap();
        assert_eq!(s, PluginLifecycleStatus::Observing);
        let s = evaluate_plugin_lifecycle_transition(s, PluginLifecycleOp::ConfirmLkg).unwrap();
        assert_eq!(s, PluginLifecycleStatus::Lkg);
    }

    #[test]
    fn promotion_authority_table_is_exhaustive_and_risk_tiered() {
        let tiers = [
            PluginRiskTier::Low,
            PluginRiskTier::Medium,
            PluginRiskTier::High,
            PluginRiskTier::Kernel,
        ];
        // Missing verified receipt always rejects fail-closed across every tier/flag combo.
        for tier in tiers {
            for human_confirmed in [false, true] {
                for opted_in in [false, true] {
                    assert_eq!(
                        evaluate_plugin_promotion_authority_with_gate1(
                            tier,
                            false,
                            human_confirmed,
                            opted_in,
                        ),
                        PluginPromotionDecision::RejectMissingRehearsal
                    );
                }
            }
        }
        // Explicit Gate 2 human confirmation approves any tier with a verified receipt.
        for tier in tiers {
            for opted_in in [false, true] {
                assert_eq!(
                    evaluate_plugin_promotion_authority_with_gate1(tier, true, true, opted_in),
                    PluginPromotionDecision::AutoPromote
                );
            }
        }
        // Only Low risk with Gate 1 opt-in may auto-promote without second human confirmation.
        assert_eq!(
            evaluate_plugin_promotion_authority_with_gate1(PluginRiskTier::Low, true, false, true),
            PluginPromotionDecision::AutoPromote
        );
        assert_eq!(
            evaluate_plugin_promotion_authority_with_gate1(PluginRiskTier::Low, true, false, false),
            PluginPromotionDecision::RequiresHumanApproval
        );
        // Medium, High, and Kernel always require Gate 2 human confirmation even if opted_in.
        for tier in [
            PluginRiskTier::Medium,
            PluginRiskTier::High,
            PluginRiskTier::Kernel,
        ] {
            for opted_in in [false, true] {
                assert_eq!(
                    evaluate_plugin_promotion_authority_with_gate1(tier, true, false, opted_in),
                    PluginPromotionDecision::RequiresHumanApproval
                );
            }
        }
        // Legacy wrapper defaults gate1_auto_promote_opted_in = false (strict safety).
        assert_eq!(
            evaluate_plugin_promotion_authority(false, false, true),
            PluginPromotionDecision::RejectMissingRehearsal
        );
        assert_eq!(
            evaluate_plugin_promotion_authority(true, false, false),
            PluginPromotionDecision::RequiresHumanApproval
        );
        assert_eq!(
            evaluate_plugin_promotion_authority(true, true, false),
            PluginPromotionDecision::RequiresHumanApproval
        );
        assert_eq!(
            evaluate_plugin_promotion_authority(true, false, true),
            PluginPromotionDecision::AutoPromote
        );
        assert_eq!(
            evaluate_plugin_promotion_authority(true, true, true),
            PluginPromotionDecision::AutoPromote
        );
    }

    #[test]
    fn observation_verdict_table_is_exhaustive() {
        assert_eq!(
            evaluate_plugin_observation_verdict(true, false, false),
            PluginObservationVerdict::AutoRollbackToLkg
        );
        assert_eq!(
            evaluate_plugin_observation_verdict(true, true, true),
            PluginObservationVerdict::AutoRollbackToLkg
        );
        assert_eq!(
            evaluate_plugin_observation_verdict(false, true, false),
            PluginObservationVerdict::PromoteToLkg
        );
        assert_eq!(
            evaluate_plugin_observation_verdict(false, true, true),
            PluginObservationVerdict::AutoRollbackToLkg
        );
        assert_eq!(
            evaluate_plugin_observation_verdict(false, false, false),
            PluginObservationVerdict::ContinueObserving
        );
    }

    #[test]
    fn routing_decision_table_fails_closed_for_unhealthy_rehearsal() {
        assert_eq!(
            evaluate_plugin_routing_decision(true, true, false),
            PluginRouteTarget::RehearsalCandidate
        );
        assert_eq!(
            evaluate_plugin_routing_decision(true, false, true),
            PluginRouteTarget::FailClosedUnavailable
        );
        assert_eq!(
            evaluate_plugin_routing_decision(false, false, true),
            PluginRouteTarget::ActiveSlot
        );
        assert_eq!(
            evaluate_plugin_routing_decision(false, true, false),
            PluginRouteTarget::FailClosedUnavailable
        );
    }

    #[test]
    fn manifest_and_default_risk_tier_validation() {
        assert_eq!(default_risk_tier_for_kind(PluginKind::EdgeGateway), PluginRiskTier::High);
        assert_eq!(default_risk_tier_for_kind(PluginKind::Tool), PluginRiskTier::Medium);
        assert_eq!(default_risk_tier_for_kind(PluginKind::Skill), PluginRiskTier::Low);

        let ok_manifest = sample_manifest(PluginKind::Tool);
        assert!(validate_plugin_manifest(&ok_manifest).is_ok());

        let mut bad_edge = sample_manifest(PluginKind::EdgeGateway);
        bad_edge.external_channel_rehearsal_mode = None;
        assert!(validate_plugin_manifest(&bad_edge).is_err());

        let mut bad_id = sample_manifest(PluginKind::Tool);
        bad_id.plugin_id = "../escape".to_string();
        assert!(validate_plugin_manifest(&bad_id).is_err());

        let mut downgraded_risk = sample_manifest(PluginKind::ExecutionBackend);
        downgraded_risk.risk_tier = PluginRiskTier::Low;
        assert!(validate_plugin_manifest(&downgraded_risk).is_err());

        let bad_receipt = RehearsalReceipt {
            receipt_id: "r1".to_string(),
            plugin_id: "sample-plugin".to_string(),
            version: "1.0.0".to_string(),
            rehearsal_project_id: "prod-project".to_string(),
            rehearsal_task_id: "t1".to_string(),
            deterministic_checks_passed: true,
            e2e_task_passed: true,
            crash_count: 0,
            error_count: 0,
            latency_p95_ms: 10,
            verified_at_ms: 1,
            summary: "ok".to_string(),
        };
        assert!(!is_rehearsal_receipt_valid(&bad_receipt, "sample-plugin", "1.0.0"));
        let good_receipt = RehearsalReceipt {
            rehearsal_project_id: "rehearsal:sample-plugin:1.0.0".to_string(),
            ..bad_receipt
        };
        assert!(is_rehearsal_receipt_valid(&good_receipt, "sample-plugin", "1.0.0"));
    }
}
