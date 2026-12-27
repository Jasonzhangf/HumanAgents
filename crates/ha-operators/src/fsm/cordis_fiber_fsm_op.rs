// @chip:circuit-pure
// @evolution:slow-bedrock
//! Pure zero-IO ontology-bound FSM and decision tables for Cordis-inspired plugin fiber
//! lifecycle, service contract upgrade cascade strategy, and LKG multi-version retention pruning.

use super::table_engine::{
    declare_ontology_transitions, ontology_enabled_operations, ontology_evaluate_transition,
    ontology_is_op_enabled, TransitionRule,
};
use super::EnabledOp;
use ha_types::circuit_ops::{on_some, when};
use pipeline_runtime::operators::flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Default number of newest healthy versions kept per dynamic plugin during retention pruning.
pub const DEFAULT_PLUGIN_HEALTHY_RETENTION: usize = 3;

/// Canonical lifecycle state for a Cordis-inspired plugin fiber.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CordisFiberStatus {
    #[default]
    Pending,
    Loading,
    Active,
    Draining,
    Unloading,
    Disposed,
    Failed,
}

/// Discrete lifecycle operations admitted by `CORDIS_FIBER_TRANSITIONS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CordisFiberOp {
    StartLoad,
    Activate,
    BeginDrain,
    BeginUnload,
    Dispose,
    Fail,
    ResetPending,
}

pub const ALL_CORDIS_FIBER_OPS: &[CordisFiberOp] = &[
    CordisFiberOp::StartLoad,
    CordisFiberOp::Activate,
    CordisFiberOp::BeginDrain,
    CordisFiberOp::BeginUnload,
    CordisFiberOp::Dispose,
    CordisFiberOp::Fail,
    CordisFiberOp::ResetPending,
];

/// Upgrade cascade strategy selected by `CORDIS_UPGRADE_CASCADE_TABLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CordisUpgradeStrategy {
    ShadowDrainInPlace,
    CascadeSuspendDependents,
}

// @table:transitions object=DynamicPlugin module=cordis_fiber_fsm_op initial=Pending
pub(crate) const CORDIS_FIBER_TRANSITIONS: &[TransitionRule<CordisFiberStatus, CordisFiberOp>] = &[
    TransitionRule::new(
        CordisFiberStatus::Pending,
        CordisFiberOp::StartLoad,
        CordisFiberStatus::Loading,
    ),
    TransitionRule::new(
        CordisFiberStatus::Pending,
        CordisFiberOp::BeginUnload,
        CordisFiberStatus::Unloading,
    ),
    TransitionRule::new(
        CordisFiberStatus::Pending,
        CordisFiberOp::Dispose,
        CordisFiberStatus::Disposed,
    ),
    TransitionRule::new(
        CordisFiberStatus::Pending,
        CordisFiberOp::Fail,
        CordisFiberStatus::Failed,
    ),
    TransitionRule::new(
        CordisFiberStatus::Loading,
        CordisFiberOp::Activate,
        CordisFiberStatus::Active,
    ),
    TransitionRule::new(
        CordisFiberStatus::Loading,
        CordisFiberOp::BeginUnload,
        CordisFiberStatus::Unloading,
    ),
    TransitionRule::new(
        CordisFiberStatus::Loading,
        CordisFiberOp::Fail,
        CordisFiberStatus::Failed,
    ),
    TransitionRule::new(
        CordisFiberStatus::Active,
        CordisFiberOp::BeginDrain,
        CordisFiberStatus::Draining,
    ),
    TransitionRule::new(
        CordisFiberStatus::Active,
        CordisFiberOp::BeginUnload,
        CordisFiberStatus::Unloading,
    ),
    TransitionRule::new(
        CordisFiberStatus::Active,
        CordisFiberOp::Fail,
        CordisFiberStatus::Failed,
    ),
    TransitionRule::new(
        CordisFiberStatus::Active,
        CordisFiberOp::ResetPending,
        CordisFiberStatus::Pending,
    ),
    TransitionRule::new(
        CordisFiberStatus::Draining,
        CordisFiberOp::BeginUnload,
        CordisFiberStatus::Unloading,
    ),
    TransitionRule::new(
        CordisFiberStatus::Draining,
        CordisFiberOp::Dispose,
        CordisFiberStatus::Disposed,
    ),
    TransitionRule::new(
        CordisFiberStatus::Draining,
        CordisFiberOp::Fail,
        CordisFiberStatus::Failed,
    ),
    TransitionRule::new(
        CordisFiberStatus::Draining,
        CordisFiberOp::ResetPending,
        CordisFiberStatus::Pending,
    ),
    TransitionRule::new(
        CordisFiberStatus::Unloading,
        CordisFiberOp::Dispose,
        CordisFiberStatus::Disposed,
    ),
    TransitionRule::new(
        CordisFiberStatus::Unloading,
        CordisFiberOp::Fail,
        CordisFiberStatus::Failed,
    ),
    TransitionRule::new(
        CordisFiberStatus::Disposed,
        CordisFiberOp::ResetPending,
        CordisFiberStatus::Pending,
    ),
    TransitionRule::new(
        CordisFiberStatus::Failed,
        CordisFiberOp::BeginUnload,
        CordisFiberStatus::Unloading,
    ),
    TransitionRule::new(
        CordisFiberStatus::Failed,
        CordisFiberOp::Dispose,
        CordisFiberStatus::Disposed,
    ),
    TransitionRule::new(
        CordisFiberStatus::Failed,
        CordisFiberOp::ResetPending,
        CordisFiberStatus::Pending,
    ),
];

declare_ontology_transitions!(
    pub(crate) fn cordis_fiber_transitions(
        "DynamicPlugin",
        CORDIS_FIBER_TRANSITIONS: TransitionRule<CordisFiberStatus, CordisFiberOp>
    )
);

pub fn evaluate_cordis_fiber_transition(
    status: CordisFiberStatus,
    op: CordisFiberOp,
) -> Result<CordisFiberStatus, String> {
    ontology_evaluate_transition(
        cordis_fiber_transitions(),
        status,
        op,
        &(),
        |_, _| "invalid CordisFiber transition",
    )
}

pub fn enabled_cordis_fiber_operations(
    status: CordisFiberStatus,
) -> Vec<EnabledOp<CordisFiberOp>> {
    ontology_enabled_operations(
        cordis_fiber_transitions(),
        status,
        ALL_CORDIS_FIBER_OPS,
        &(),
        |_, _| "operation not enabled in current CordisFiber state",
    )
}

pub fn is_cordis_fiber_op_enabled(status: CordisFiberStatus, op: CordisFiberOp) -> bool {
    ontology_is_op_enabled(cordis_fiber_transitions(), status, op, &())
}

// @table:decisions id=cordis_fiber_fsm_op.upgrade_cascade object=DynamicPlugin hit=unique
// Fact vector: [same_contract_version, has_dependents]
pub const CORDIS_UPGRADE_CASCADE_TABLE: &[FlagRow<CordisUpgradeStrategy, 2>] = &[
    FlagRow {
        when: [IS, ANY],
        out: CordisUpgradeStrategy::ShadowDrainInPlace,
    },
    FlagRow {
        when: [NOT, IS],
        out: CordisUpgradeStrategy::CascadeSuspendDependents,
    },
    FlagRow {
        when: [NOT, NOT],
        out: CordisUpgradeStrategy::ShadowDrainInPlace,
    },
];

pub fn evaluate_cordis_upgrade_strategy(
    same_contract_version: bool,
    has_dependents: bool,
) -> CordisUpgradeStrategy {
    FlagRowPolicy {
        rules: CORDIS_UPGRADE_CASCADE_TABLE,
    }
    .decide([same_contract_version, has_dependents])
    .expect("exhaustive unique CORDIS_UPGRADE_CASCADE_TABLE")
}

/// Computes which immutable plugin version directories are eligible for deletion.
///
/// Always retains `active`, `lkg`, and up to `keep_healthy` newest unique versions from
/// `versions_oldest_first`. Returns eligible versions in oldest-first order.
pub fn plan_lkg_retention_pruning(
    versions_oldest_first: &[&str],
    active: Option<&str>,
    lkg: Option<&str>,
    keep_healthy: usize,
) -> Vec<String> {
    let mut keep = BTreeSet::new();
    on_some(active, |a| {
        keep.insert(a);
    });
    on_some(lkg, |l| {
        keep.insert(l);
    });
    let mut newest_kept = BTreeSet::new();
    for ver in versions_oldest_first.iter().rev() {
        when(newest_kept.len() < keep_healthy && newest_kept.insert(*ver), || {
            keep.insert(*ver);
        });
    }

    let mut seen_pruned = BTreeSet::new();
    let mut pruned = Vec::new();
    for ver in versions_oldest_first {
        when(!keep.contains(*ver) && seen_pruned.insert(*ver), || {
            pruned.push((*ver).to_string());
        });
    }
    pruned
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fiber_fsm_happy_path_and_invalid_skips() {
        assert!(evaluate_cordis_fiber_transition(
            CordisFiberStatus::Pending,
            CordisFiberOp::Activate
        )
        .is_err());
        assert!(evaluate_cordis_fiber_transition(
            CordisFiberStatus::Disposed,
            CordisFiberOp::StartLoad
        )
        .is_err());

        let s = evaluate_cordis_fiber_transition(
            CordisFiberStatus::Pending,
            CordisFiberOp::StartLoad,
        )
        .unwrap();
        assert_eq!(s, CordisFiberStatus::Loading);
        let s = evaluate_cordis_fiber_transition(s, CordisFiberOp::Activate).unwrap();
        assert_eq!(s, CordisFiberStatus::Active);
        let s = evaluate_cordis_fiber_transition(s, CordisFiberOp::BeginDrain).unwrap();
        assert_eq!(s, CordisFiberStatus::Draining);
        let s = evaluate_cordis_fiber_transition(s, CordisFiberOp::BeginUnload).unwrap();
        assert_eq!(s, CordisFiberStatus::Unloading);
        let s = evaluate_cordis_fiber_transition(s, CordisFiberOp::Dispose).unwrap();
        assert_eq!(s, CordisFiberStatus::Disposed);
        let s = evaluate_cordis_fiber_transition(s, CordisFiberOp::ResetPending).unwrap();
        assert_eq!(s, CordisFiberStatus::Pending);
    }

    #[test]
    fn fiber_fsm_cascade_suspend_and_fail_recovery() {
        let s = evaluate_cordis_fiber_transition(
            CordisFiberStatus::Active,
            CordisFiberOp::ResetPending,
        )
        .unwrap();
        assert_eq!(s, CordisFiberStatus::Pending);

        let failed = evaluate_cordis_fiber_transition(
            CordisFiberStatus::Loading,
            CordisFiberOp::Fail,
        )
        .unwrap();
        assert_eq!(failed, CordisFiberStatus::Failed);
        assert!(is_cordis_fiber_op_enabled(
            failed,
            CordisFiberOp::ResetPending
        ));
        assert!(!is_cordis_fiber_op_enabled(failed, CordisFiberOp::Activate));
        assert_eq!(
            evaluate_cordis_fiber_transition(failed, CordisFiberOp::ResetPending).unwrap(),
            CordisFiberStatus::Pending
        );
    }

    #[test]
    fn upgrade_cascade_table_is_exhaustive() {
        assert_eq!(
            evaluate_cordis_upgrade_strategy(true, false),
            CordisUpgradeStrategy::ShadowDrainInPlace
        );
        assert_eq!(
            evaluate_cordis_upgrade_strategy(true, true),
            CordisUpgradeStrategy::ShadowDrainInPlace
        );
        assert_eq!(
            evaluate_cordis_upgrade_strategy(false, true),
            CordisUpgradeStrategy::CascadeSuspendDependents
        );
        assert_eq!(
            evaluate_cordis_upgrade_strategy(false, false),
            CordisUpgradeStrategy::ShadowDrainInPlace
        );
    }

    #[test]
    fn retention_pruning_preserves_active_lkg_and_newest_n() {
        // Basic: keep newest 3 (v3, v4, v5), active=v5, lkg=v4 -> prune v1, v2.
        assert_eq!(
            plan_lkg_retention_pruning(
                &["v1", "v2", "v3", "v4", "v5"],
                Some("v5"),
                Some("v4"),
                DEFAULT_PLUGIN_HEALTHY_RETENTION,
            ),
            vec!["v1".to_string(), "v2".to_string()]
        );

        // Pinned old active/lkg must never be deleted even outside newest 3.
        assert_eq!(
            plan_lkg_retention_pruning(
                &["v1", "v2", "v3", "v4", "v5", "v6"],
                Some("v1"),
                Some("v2"),
                3,
            ),
            vec!["v3".to_string()]
        );

        // Fewer than or equal to keep_healthy -> nothing pruned.
        assert!(plan_lkg_retention_pruning(&["v1", "v2"], Some("v2"), Some("v1"), 3).is_empty());

        // keep_healthy == 0 keeps only pinned active & lkg.
        assert_eq!(
            plan_lkg_retention_pruning(&["v1", "v2", "v3"], Some("v3"), Some("v1"), 0),
            vec!["v2".to_string()]
        );

        // Duplicates handled deterministically.
        assert_eq!(
            plan_lkg_retention_pruning(&["v1", "v1", "v2", "v3", "v3", "v4"], None, None, 2),
            vec!["v1".to_string(), "v2".to_string()]
        );

        // Empty list returns empty.
        assert!(plan_lkg_retention_pruning(&[], Some("v1"), None, 3).is_empty());
    }
}
