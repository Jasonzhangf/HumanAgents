//! Strongly-typed L3 Peripheral domain ports for Subject `S7_PATROL_TELEMETRY`
//! (external patrol event ingestion).

use super::{non_empty, ProjectScopeId};
use crate::InboxPriority;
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

/// Inputs for validating and constructing an `AdmittedPatrolEvent`.
pub struct AdmittedPatrolEventInput<'a> {
    pub sweep: PatrolSweepRef,
    pub pool_key: &'a str,
    pub source_id: &'a str,
    pub dedup_key: &'a str,
    pub status: &'a str,
    pub severity: InboxPriority,
    pub summary: String,
    pub fingerprint: &'a str,
    pub metrics: Option<Value>,
    pub now_epoch: i64,
    pub retry_after_secs: i64,
    pub decision: PatrolIngestDecision,
}

impl AdmittedPatrolEvent {
    pub fn new(input: AdmittedPatrolEventInput<'_>) -> Result<Self, String> {
        let AdmittedPatrolEventInput {
            sweep,
            pool_key,
            source_id,
            dedup_key,
            status,
            severity,
            summary,
            fingerprint,
            metrics,
            now_epoch,
            retry_after_secs,
            decision,
        } = input;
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

