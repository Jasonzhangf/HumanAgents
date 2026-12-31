//! Strongly-typed L3 Peripheral domain ports for Subject `S7_PATROL_TELEMETRY`
//! (external patrol event ingestion).

use super::{non_empty, ProjectScopeId, SubjectMintSeal};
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

/// Owned fields extracted from `AdmittedPatrolEvent` via `into_parts`.
pub struct PatrolEventParts {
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

/// Admitted external patrol event ingestion plan emitted by `S7_PATROL_INGEST`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdmittedPatrolEvent {
    sweep: PatrolSweepRef,
    pool_key: String,
    source_id: String,
    dedup_key: String,
    status: String,
    severity: InboxPriority,
    summary: String,
    fingerprint: String,
    metrics: Option<Value>,
    now_epoch: i64,
    retry_after_secs: i64,
    changed: bool,
    mark_pending_evaluation: bool,
    decision: PatrolIngestDecision,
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
    pub fn mint(
        _seal: SubjectMintSeal,
        input: AdmittedPatrolEventInput<'_>,
    ) -> Result<Self, String> {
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

    pub fn sweep(&self) -> &PatrolSweepRef {
        &self.sweep
    }

    pub fn pool_key(&self) -> &str {
        &self.pool_key
    }

    pub fn source_id(&self) -> &str {
        &self.source_id
    }

    pub fn dedup_key(&self) -> &str {
        &self.dedup_key
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn severity(&self) -> InboxPriority {
        self.severity
    }

    pub fn summary(&self) -> &str {
        &self.summary
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub fn metrics(&self) -> Option<&Value> {
        self.metrics.as_ref()
    }

    pub fn now_epoch(&self) -> i64 {
        self.now_epoch
    }

    pub fn retry_after_secs(&self) -> i64 {
        self.retry_after_secs
    }

    pub fn changed(&self) -> bool {
        self.changed
    }

    pub fn mark_pending_evaluation(&self) -> bool {
        self.mark_pending_evaluation
    }

    pub fn decision(&self) -> PatrolIngestDecision {
        self.decision
    }

    pub fn into_parts(self) -> PatrolEventParts {
        PatrolEventParts {
            sweep: self.sweep,
            pool_key: self.pool_key,
            source_id: self.source_id,
            dedup_key: self.dedup_key,
            status: self.status,
            severity: self.severity,
            summary: self.summary,
            fingerprint: self.fingerprint,
            metrics: self.metrics,
            now_epoch: self.now_epoch,
            retry_after_secs: self.retry_after_secs,
            changed: self.changed,
            mark_pending_evaluation: self.mark_pending_evaluation,
            decision: self.decision,
        }
    }
}

