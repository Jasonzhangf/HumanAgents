// @chip:circuit-pure
// @evolution:slow-bedrock
//! Unified zero-branch error anti-storm policy tables and bounded streak tracker.
//! Built exclusively with canonical `pipeline_runtime::operators` row types
//! (`RangeBucketRow` + `FlagRow`) and zero hand-written discrete control flow.
//! Shared across TaskAdmission, TaskProvider, ClusterRelay, and ChannelGateway (qqbot).

use ha_types::circuit_ops::{mux2_lazy, when};
use ha_types::{TaskStage, TaskStatus};
use pipeline_runtime::operators::flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT};
use pipeline_runtime::operators::lut::{range_bucket_lut, RangeBucketRow};
use std::collections::BTreeMap;

pub const ERROR_STORM_TRACKER_MAX_KEYS: usize = 256;
pub const ERROR_STORM_LOG_HEARTBEAT_MS: u64 = 60_000;
pub const ERROR_STORM_ADMISSION_BREAKER_STREAK: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ErrorStormDomain {
    TaskAdmission,
    TaskProvider,
    ClusterRelay,
    ChannelGateway,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorStormLogDisposition {
    Emit,
    Suppress,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorStormAdmissionDisposition {
    AllowWithBackoff,
    TripCircuitBreaker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmitEpochMismatchDisposition {
    ProceedWithCurrentEpoch,
    AbsorbStaleWakeup,
    RejectCasConflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueEpochMismatchDisposition {
    ReconcileWithCurrent,
    AbsorbAlreadyQueued,
    RejectCasConflict,
}

// @table:decisions id=error_storm_op.backoff object=ErrorStormBackoff hit=unique
pub const ERROR_STORM_BACKOFF_TABLE: &[RangeBucketRow<u32, u64>] = &[
    RangeBucketRow { min_incl: None, max_excl: Some(2), out: 1_000 },
    RangeBucketRow { min_incl: Some(2), max_excl: Some(3), out: 2_000 },
    RangeBucketRow { min_incl: Some(3), max_excl: Some(4), out: 5_000 },
    RangeBucketRow { min_incl: Some(4), max_excl: Some(5), out: 15_000 },
    RangeBucketRow { min_incl: Some(5), max_excl: Some(6), out: 30_000 },
    RangeBucketRow { min_incl: Some(6), max_excl: None, out: 60_000 },
];

// @table:decisions id=error_storm_op.log_throttle object=ErrorStormLogThrottle hit=unique
// Fact vector: [is_milestone_streak, heartbeat_elapsed]
pub const ERROR_STORM_LOG_THROTTLE_TABLE: &[FlagRow<ErrorStormLogDisposition, 2>] = &[
    FlagRow { when: [IS, ANY], out: ErrorStormLogDisposition::Emit },
    FlagRow { when: [NOT, IS], out: ErrorStormLogDisposition::Emit },
    FlagRow { when: [NOT, NOT], out: ErrorStormLogDisposition::Suppress },
];

// @table:decisions id=error_storm_op.admission_gate object=ErrorStormAdmissionGate hit=unique
pub const ERROR_STORM_ADMISSION_GATE_TABLE: &[RangeBucketRow<u32, ErrorStormAdmissionDisposition>] = &[
    RangeBucketRow {
        min_incl: None,
        max_excl: Some(ERROR_STORM_ADMISSION_BREAKER_STREAK),
        out: ErrorStormAdmissionDisposition::AllowWithBackoff,
    },
    RangeBucketRow {
        min_incl: Some(ERROR_STORM_ADMISSION_BREAKER_STREAK),
        max_excl: None,
        out: ErrorStormAdmissionDisposition::TripCircuitBreaker,
    },
];

// @table:decisions id=error_storm_op.admit_epoch_mismatch object=AdmitEpochMismatch hit=unique
// Fact vector: [same_owner, is_queued, is_absorbable_non_queued]
pub const ADMIT_EPOCH_MISMATCH_TABLE: &[FlagRow<AdmitEpochMismatchDisposition, 3>] = &[
    FlagRow { when: [IS, IS, ANY], out: AdmitEpochMismatchDisposition::ProceedWithCurrentEpoch },
    FlagRow { when: [IS, NOT, IS], out: AdmitEpochMismatchDisposition::AbsorbStaleWakeup },
    FlagRow { when: [IS, NOT, NOT], out: AdmitEpochMismatchDisposition::RejectCasConflict },
    FlagRow { when: [NOT, ANY, ANY], out: AdmitEpochMismatchDisposition::RejectCasConflict },
];

// @table:decisions id=error_storm_op.queue_epoch_mismatch object=QueueEpochMismatch hit=unique
// Fact vector: [same_owner, forward_epoch, already_queued]
pub const QUEUE_EPOCH_MISMATCH_TABLE: &[FlagRow<QueueEpochMismatchDisposition, 3>] = &[
    FlagRow { when: [IS, IS, IS], out: QueueEpochMismatchDisposition::AbsorbAlreadyQueued },
    FlagRow { when: [IS, IS, NOT], out: QueueEpochMismatchDisposition::ReconcileWithCurrent },
    FlagRow { when: [IS, NOT, ANY], out: QueueEpochMismatchDisposition::RejectCasConflict },
    FlagRow { when: [NOT, ANY, ANY], out: QueueEpochMismatchDisposition::RejectCasConflict },
];

pub fn evaluate_error_storm_backoff_ms(_domain: ErrorStormDomain, streak: u32) -> u64 {
    range_bucket_lut(ERROR_STORM_BACKOFF_TABLE, streak)
        .expect("exhaustive unique ErrorStormBackoff table")
}

pub fn evaluate_error_storm_log_throttle_with_heartbeat(
    streak: u32,
    elapsed_since_emit_ms: u64,
    heartbeat_ms: u64,
) -> ErrorStormLogDisposition {
    let periodic_after_10 = streak > 10 && (streak.saturating_sub(10) % 25) == 0;
    let is_milestone_streak = streak == 1 || streak == 3 || streak == 10 || periodic_after_10;
    let heartbeat_elapsed = elapsed_since_emit_ms >= heartbeat_ms;
    FlagRowPolicy { rules: ERROR_STORM_LOG_THROTTLE_TABLE }
        .decide([is_milestone_streak, heartbeat_elapsed])
        .expect("exhaustive unique ErrorStormLogThrottle table")
}

pub fn evaluate_error_storm_log_throttle(
    streak: u32,
    elapsed_since_emit_ms: u64,
) -> ErrorStormLogDisposition {
    evaluate_error_storm_log_throttle_with_heartbeat(
        streak,
        elapsed_since_emit_ms,
        ERROR_STORM_LOG_HEARTBEAT_MS,
    )
}

pub fn evaluate_error_storm_admission_gate_with_streak(
    streak: u32,
    breaker_streak: u32,
) -> ErrorStormAdmissionDisposition {
    mux2_lazy(
        streak >= breaker_streak.max(1),
        || ErrorStormAdmissionDisposition::TripCircuitBreaker,
        || ErrorStormAdmissionDisposition::AllowWithBackoff,
    )
}

pub fn evaluate_error_storm_admission_gate(streak: u32) -> ErrorStormAdmissionDisposition {
    range_bucket_lut(ERROR_STORM_ADMISSION_GATE_TABLE, streak)
        .expect("exhaustive unique ErrorStormAdmissionGate table")
}

pub fn evaluate_admit_epoch_mismatch(
    same_owner: bool,
    status: TaskStatus,
    stage: Option<TaskStage>,
) -> AdmitEpochMismatchDisposition {
    let is_closed_stage = stage == Some(TaskStage::Closed);
    let is_queued = status == TaskStatus::Queued && !is_closed_stage;
    let is_absorbable_non_queued = is_closed_stage
        || matches!(
            status,
            TaskStatus::Running
                | TaskStatus::Succeeded
                | TaskStatus::Waiting
                | TaskStatus::Blocked
                | TaskStatus::Stopped
        );
    FlagRowPolicy { rules: ADMIT_EPOCH_MISMATCH_TABLE }
        .decide([same_owner, is_queued, is_absorbable_non_queued])
        .expect("exhaustive unique AdmitEpochMismatch table")
}

pub fn evaluate_queue_epoch_mismatch(
    same_owner: bool,
    forward_epoch: bool,
    status: TaskStatus,
    stage: Option<TaskStage>,
) -> QueueEpochMismatchDisposition {
    let already_queued = status == TaskStatus::Queued && stage != Some(TaskStage::Closed);
    FlagRowPolicy { rules: QUEUE_EPOCH_MISMATCH_TABLE }
        .decide([same_owner, forward_epoch, already_queued])
        .expect("exhaustive unique QueueEpochMismatch table")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorStormOutcome {
    pub streak: u32,
    pub backoff_ms: u64,
    pub log_disposition: ErrorStormLogDisposition,
    pub suppressed_since_last_emit: u32,
    pub admission_disposition: ErrorStormAdmissionDisposition,
}

#[derive(Debug, Clone, Copy)]
struct ErrorStormEntry {
    streak: u32,
    last_seen_ms: u64,
    last_emit_ms: u64,
    suppressed_since_last_emit: u32,
}

#[derive(Debug, Clone)]
pub struct ErrorStormTracker {
    max_keys: usize,
    entries: BTreeMap<(ErrorStormDomain, String), ErrorStormEntry>,
}

impl Default for ErrorStormTracker {
    fn default() -> Self {
        Self::new(ERROR_STORM_TRACKER_MAX_KEYS)
    }
}

impl ErrorStormTracker {
    pub fn new(max_keys: usize) -> Self {
        Self {
            max_keys: max_keys.max(1),
            entries: BTreeMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self, domain: ErrorStormDomain, key: &str) {
        self.entries.remove(&(domain, key.to_string()));
    }

    pub fn record_error_with_tunables(
        &mut self,
        domain: ErrorStormDomain,
        key: &str,
        now_ms: u64,
        max_keys: usize,
        breaker_streak: u32,
        heartbeat_ms: u64,
    ) -> ErrorStormOutcome {
        self.max_keys = max_keys.max(1);
        let map_key = (domain, key.to_string());
        let needs_eviction =
            !self.entries.contains_key(&map_key) && self.entries.len() >= self.max_keys;
        when(needs_eviction, || {
            let oldest_key = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_seen_ms)
                .map(|(k, _)| k.clone());
            let _removed = oldest_key.and_then(|k| self.entries.remove(&k));
        });

        let prev = self.entries.get(&map_key).copied();
        let streak = prev.map_or(1, |e| e.streak.saturating_add(1));
        let elapsed_since_emit_ms =
            prev.map_or(0, |e| now_ms.saturating_sub(e.last_emit_ms));
        let log_disposition =
            evaluate_error_storm_log_throttle_with_heartbeat(streak, elapsed_since_emit_ms, heartbeat_ms);
        let should_emit = log_disposition == ErrorStormLogDisposition::Emit;
        let suppressed_since_last_emit =
            prev.map_or(0, |e| e.suppressed_since_last_emit);
        let next_last_emit_ms = mux2_lazy(
            should_emit,
            || now_ms,
            || prev.map_or(now_ms, |e| e.last_emit_ms),
        );
        let next_suppressed = mux2_lazy(
            should_emit,
            || 0,
            || suppressed_since_last_emit.saturating_add(1),
        );
        self.entries.insert(
            map_key,
            ErrorStormEntry {
                streak,
                last_seen_ms: now_ms,
                last_emit_ms: next_last_emit_ms,
                suppressed_since_last_emit: next_suppressed,
            },
        );
        let backoff_ms = evaluate_error_storm_backoff_ms(domain, streak);
        let admission_disposition =
            evaluate_error_storm_admission_gate_with_streak(streak, breaker_streak);
        ErrorStormOutcome {
            streak,
            backoff_ms,
            log_disposition,
            suppressed_since_last_emit,
            admission_disposition,
        }
    }

    pub fn record_error(
        &mut self,
        domain: ErrorStormDomain,
        key: &str,
        now_ms: u64,
    ) -> ErrorStormOutcome {
        self.record_error_with_tunables(
            domain,
            key,
            now_ms,
            self.max_keys,
            ERROR_STORM_ADMISSION_BREAKER_STREAK,
            ERROR_STORM_LOG_HEARTBEAT_MS,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_epoch_mismatch_table_covers_all_dispositions() {
        assert_eq!(
            evaluate_queue_epoch_mismatch(true, true, TaskStatus::Queued, None),
            QueueEpochMismatchDisposition::AbsorbAlreadyQueued
        );
        assert_eq!(
            evaluate_queue_epoch_mismatch(true, true, TaskStatus::Waiting, None),
            QueueEpochMismatchDisposition::ReconcileWithCurrent
        );
        assert_eq!(
            evaluate_queue_epoch_mismatch(
                true,
                true,
                TaskStatus::Queued,
                Some(TaskStage::Closed),
            ),
            QueueEpochMismatchDisposition::ReconcileWithCurrent
        );
        assert_eq!(
            evaluate_queue_epoch_mismatch(true, false, TaskStatus::Waiting, None),
            QueueEpochMismatchDisposition::RejectCasConflict
        );
        assert_eq!(
            evaluate_queue_epoch_mismatch(true, false, TaskStatus::Queued, None),
            QueueEpochMismatchDisposition::RejectCasConflict
        );
        assert_eq!(
            evaluate_queue_epoch_mismatch(false, true, TaskStatus::Waiting, None),
            QueueEpochMismatchDisposition::RejectCasConflict
        );
        assert_eq!(
            evaluate_queue_epoch_mismatch(false, true, TaskStatus::Queued, None),
            QueueEpochMismatchDisposition::RejectCasConflict
        );
    }
}
