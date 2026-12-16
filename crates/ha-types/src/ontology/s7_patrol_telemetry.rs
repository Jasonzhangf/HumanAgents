//! Strongly-typed L3 Peripheral domain ports for Subject `S7_PATROL_TELEMETRY`
//! (Watchdog anomaly sweep and external patrol event ingestion).

use super::{non_empty, ProjectScopeId};
use crate::InboxPriority;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Strongly-typed reference to one patrol sweep or external patrol source scope.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PatrolSweepRef {
    sweep_id: String,
    project: Option<ProjectScopeId>,
}

impl PatrolSweepRef {
    pub fn new(sweep_id: &str, project: Option<ProjectScopeId>) -> Result<Self, String> {
        Ok(Self {
            sweep_id: non_empty(sweep_id, "sweepId")?,
            project,
        })
    }

    pub fn sweep_id(&self) -> &str {
        &self.sweep_id
    }

    pub fn project(&self) -> Option<&ProjectScopeId> {
        self.project.as_ref()
    }
}

/// Ordered execution phases of the 5-phase watchdog anomaly sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchdogSweepPhase {
    ReconcileGlobalLedgers,
    SweepMissingLivePoolOrphans,
    AlertAbnormalChildrenImmediate,
    WakeSettledChildWaves,
    WakeReadyForReviewOwners,
    SweepUnattendedTicketHolders,
    PersistAndFinalizeSweep,
}

/// Ordered phase execution plan produced by `S7_WATCHDOG_SWEEP`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchdogSweepPhasePlan {
    phases: Vec<WatchdogSweepPhase>,
    pub persist_on_changes: bool,
}

impl WatchdogSweepPhasePlan {
    pub fn new(phases: Vec<WatchdogSweepPhase>, persist_on_changes: bool) -> Result<Self, String> {
        if phases.is_empty() {
            return Err("watchdog sweep phase plan must contain at least one phase".to_string());
        }
        Ok(Self {
            phases,
            persist_on_changes,
        })
    }

    pub fn phases(&self) -> &[WatchdogSweepPhase] {
        &self.phases
    }

    pub fn includes_phase(&self, phase: WatchdogSweepPhase) -> bool {
        self.phases.contains(&phase)
    }

    pub fn should_persist_woken_state(
        &self,
        anomaly_ids: &[String],
        woken_parents: &[String],
        woken_reviewers: &[String],
        woken_orphan_tickets: &[String],
        reported_provider_error_tickets: &[String],
    ) -> bool {
        self.persist_on_changes
            && (!anomaly_ids.is_empty()
                || !woken_parents.is_empty()
                || !woken_reviewers.is_empty()
                || !woken_orphan_tickets.is_empty()
                || !reported_provider_error_tickets.is_empty())
    }
}

/// Admitted watchdog anomaly sweep plan emitted by `S7_WATCHDOG_SWEEP`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedWatchdogSweep {
    pub sweep: PatrolSweepRef,
    pub phase_plan: WatchdogSweepPhasePlan,
    pub include_ticket_holders: bool,
}

/// Disposition decided by `S7_PATROL_INGEST` for an incoming external patrol event snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PatrolIngestDecision {
    /// Registered source is disabled; skip pool mutation and return `accepted: false`.
    SkipDisabled,
    /// Pool entry exists with identical status and fingerprint; increment occurrence count only.
    MergeUnchanged,
    /// New or changed recovery (`ok`) snapshot; queue for comparator auto-clear without waking.
    QueueRecoveryOk,
    /// New or changed alert snapshot while source is inside persisted silence window.
    QueueChangedSilenced { retry_after_secs: i64 },
    /// New or changed alert snapshot outside silence window; ready for comparator wakeup evaluation.
    QueueChangedReady,
}

impl PatrolIngestDecision {
    pub fn is_accepted(self) -> bool {
        !matches!(self, Self::SkipDisabled)
    }

    pub fn is_changed(self) -> bool {
        matches!(
            self,
            Self::QueueRecoveryOk | Self::QueueChangedSilenced { .. } | Self::QueueChangedReady
        )
    }

    pub fn should_mark_pending(self) -> bool {
        self.is_changed()
    }
}

/// Admitted external patrol event ingestion plan emitted by `S7_PATROL_INGEST`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdmittedPatrolEvent {
    pub sweep: PatrolSweepRef,
    pub pool_key: String,
    pub source_id: String,
    pub dedup_key: String,
    pub status: String,
    pub severity: InboxPriority,
    pub summary: String,
    pub fingerprint: String,
    pub metrics: Option<Value>,
    pub now_epoch: i64,
    pub retry_after_secs: i64,
    pub changed: bool,
    pub mark_pending_evaluation: bool,
    pub decision: PatrolIngestDecision,
}

impl AdmittedPatrolEvent {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        sweep: PatrolSweepRef,
        pool_key: &str,
        source_id: &str,
        dedup_key: &str,
        status: &str,
        severity: InboxPriority,
        summary: String,
        fingerprint: &str,
        metrics: Option<Value>,
        now_epoch: i64,
        retry_after_secs: i64,
        decision: PatrolIngestDecision,
    ) -> Result<Self, String> {
        let changed = decision.is_changed();
        let mark_pending_evaluation = decision.should_mark_pending();
        Ok(Self {
            sweep,
            pool_key: non_empty(pool_key, "poolKey")?,
            source_id: non_empty(source_id, "sourceId")?,
            dedup_key: non_empty(dedup_key, "dedupKey")?,
            status: non_empty(status, "status")?,
            severity,
            summary,
            fingerprint: non_empty(fingerprint, "fingerprint")?,
            metrics,
            now_epoch,
            retry_after_secs: retry_after_secs.max(0),
            changed,
            mark_pending_evaluation,
            decision,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patrol_sweep_ref_requires_non_empty_id_and_trims() {
        assert!(PatrolSweepRef::new("   ", None).is_err());
        let proj = ProjectScopeId::parse("proj-patrol").unwrap();
        let r = PatrolSweepRef::new(" watchdog-anomaly-sweep ", Some(proj)).unwrap();
        assert_eq!(r.sweep_id(), "watchdog-anomaly-sweep");
        assert_eq!(r.project().map(ProjectScopeId::as_str), Some("proj-patrol"));
    }

    #[test]
    fn watchdog_phase_plan_rejects_empty_and_checks_persistence() {
        assert!(WatchdogSweepPhasePlan::new(vec![], true).is_err());
        let plan = WatchdogSweepPhasePlan::new(
            vec![
                WatchdogSweepPhase::ReconcileGlobalLedgers,
                WatchdogSweepPhase::PersistAndFinalizeSweep,
            ],
            true,
        )
        .unwrap();
        assert!(!plan.should_persist_woken_state(&[], &[], &[], &[], &[]));
        assert!(plan.should_persist_woken_state(&["t-1".into()], &[], &[], &[], &[]));
    }

    #[test]
    fn admitted_patrol_event_derives_flags_from_decision() {
        let sweep = PatrolSweepRef::new("homewrt-net", None).unwrap();
        let silenced = AdmittedPatrolEvent::new(
            sweep.clone(),
            "homewrt-net:dns",
            "homewrt-net",
            "dns",
            "alert",
            InboxPriority::P1,
            "dns timeout".into(),
            "alert:P1:dns timeout",
            None,
            1_000,
            3_500,
            PatrolIngestDecision::QueueChangedSilenced {
                retry_after_secs: 3_500,
            },
        )
        .unwrap();
        assert!(silenced.decision.is_accepted());
        assert!(silenced.changed);
        assert!(silenced.mark_pending_evaluation);

        let unchanged = AdmittedPatrolEvent::new(
            sweep,
            "homewrt-net:dns",
            "homewrt-net",
            "dns",
            "alert",
            InboxPriority::P1,
            "dns timeout".into(),
            "alert:P1:dns timeout",
            None,
            1_100,
            0,
            PatrolIngestDecision::MergeUnchanged,
        )
        .unwrap();
        assert!(unchanged.decision.is_accepted());
        assert!(!unchanged.changed);
        assert!(!unchanged.mark_pending_evaluation);
    }
}
