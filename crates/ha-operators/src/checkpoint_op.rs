use ha_types::{
    CheckpointData, CompressedCheckpoint, JournalSink, KernelError, MessageRole, ModelMessage,
    TaskSnapshot, TaskStage,
};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

pub const AGENT_SAVE_DEFAULT_KEEP_RECENT_STEPS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyntheticWrapperPrefixRow {
    pub prefix: &'static str,
    pub stops_warm_prefix_lock: bool,
    pub strip_from_retained_tail: bool,
}

// @table:protocols object=SyntheticWrapperPrefix module=checkpoint_op
pub const SYNTHETIC_WRAPPER_PREFIX_TABLE: &[SyntheticWrapperPrefixRow] = &[
    SyntheticWrapperPrefixRow { prefix: "<active-goal-anchor>", stops_warm_prefix_lock: false, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<runtime-inputs>", stops_warm_prefix_lock: true, strip_from_retained_tail: false },
    SyntheticWrapperPrefixRow { prefix: "<latest-user-decisions", stops_warm_prefix_lock: true, strip_from_retained_tail: false },
    SyntheticWrapperPrefixRow { prefix: "<runtime-executor-notice", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<runtime-provider-notice", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<goal-patch-pointer", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<manager-scope-diagnosis", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<manager-delivery-rejection", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<swarm-updates>", stops_warm_prefix_lock: true, strip_from_retained_tail: false },
    SyntheticWrapperPrefixRow { prefix: "<project-swarm-concurrency", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<task-execution-scope", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<step-clock-anchor>", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<checkpoint-pointer", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<current-checkpoint-handoff", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<recent-session-delivery-handoff", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<abandoned-branches>", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<checkpoint-resume", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<boot-recovery-notice", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<checkpoint-pacing-hint", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<inflight-project-tasks", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<goal-update-check>", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<session-task-tags>", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<workspace-orientation", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<swarm-board-delta", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<global-ceo-situation-digest>", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
    SyntheticWrapperPrefixRow { prefix: "<charter-exploration-nudge", stops_warm_prefix_lock: true, strip_from_retained_tail: true },
];

pub fn lookup_synthetic_wrapper_prefix(content: &str) -> Option<&'static SyntheticWrapperPrefixRow> {
    let trimmed = content.trim_start();
    appsdk_table_engine::find_rule(SYNTHETIC_WRAPPER_PREFIX_TABLE, |r| {
        trimmed.starts_with(r.prefix)
    })
    .expect("SYNTHETIC_WRAPPER_PREFIX_TABLE must stay unique")
}

pub fn is_dynamic_tail_wrapper(content: &str) -> bool {
    lookup_synthetic_wrapper_prefix(content).is_some_and(|r| r.stops_warm_prefix_lock)
}

pub fn is_strip_from_retained_tail_wrapper(content: &str) -> bool {
    lookup_synthetic_wrapper_prefix(content).is_some_and(|r| r.strip_from_retained_tail)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionOutcomeClass {
    Continued,
    Stopped,
    Failed,
    Succeeded,
}

// @table:decisions object=CompactionOutcomeClass module=checkpoint_op
pub const COMPACTION_OUTCOME_CLASS_TABLE: &[(&'static str, CompactionOutcomeClass)] = &[
    ("continued", CompactionOutcomeClass::Continued),
    ("stopped", CompactionOutcomeClass::Stopped),
    ("cancelled", CompactionOutcomeClass::Stopped),
    ("canceled", CompactionOutcomeClass::Stopped),
    ("failed", CompactionOutcomeClass::Failed),
    ("error", CompactionOutcomeClass::Failed),
    ("succeeded", CompactionOutcomeClass::Succeeded),
    ("completed", CompactionOutcomeClass::Succeeded),
    ("done", CompactionOutcomeClass::Succeeded),
    ("ok", CompactionOutcomeClass::Succeeded),
];

pub fn classify_compaction_outcome(outcome: &str) -> CompactionOutcomeClass {
    let norm = outcome.trim().to_ascii_lowercase();
    pipeline_runtime::operators::lut::lookup_unique(COMPACTION_OUTCOME_CLASS_TABLE, |r| {
        r.0 == norm
    })
    .map_or(CompactionOutcomeClass::Succeeded, |r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionTailRetention {
    KeepRecentLiveSteps,
    DropOnCompletedClose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionFoldBoundaryPolicy {
    KeepUnchanged,
    FoldStrictlyBeforeNewCheckpoint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReopenHandoffKind {
    ActiveContinuation,
    InterruptedResume,
    CompletedDeliveryReference,
}

// @table:decisions object=ReopenHandoffKind module=checkpoint_op
pub const REOPEN_HANDOFF_KIND_TABLE: &[(CompactionOutcomeClass, ReopenHandoffKind)] = &[
    (CompactionOutcomeClass::Continued, ReopenHandoffKind::ActiveContinuation),
    (CompactionOutcomeClass::Stopped, ReopenHandoffKind::InterruptedResume),
    (CompactionOutcomeClass::Failed, ReopenHandoffKind::InterruptedResume),
    (CompactionOutcomeClass::Succeeded, ReopenHandoffKind::CompletedDeliveryReference),
];

pub fn evaluate_reopen_handoff_kind_for_class(class: CompactionOutcomeClass) -> ReopenHandoffKind {
    appsdk_table_engine::find_rule(REOPEN_HANDOFF_KIND_TABLE, |r| r.0 == class)
        .expect("REOPEN_HANDOFF_KIND_TABLE must stay unique")
        .expect("total REOPEN_HANDOFF_KIND_TABLE")
        .1
}

pub fn evaluate_reopen_handoff_kind(outcome: &str) -> ReopenHandoffKind {
    evaluate_reopen_handoff_kind_for_class(classify_compaction_outcome(outcome))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionLifecycleTrigger {
    AgentSave,
    AutoRotation,
    PendingAtomicSave,
    UiStop,
    Steered,
    TurnEnd,
    TaskClose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionLifecyclePolicyRow {
    pub trigger: CompactionLifecycleTrigger,
    pub outcome_class: CompactionOutcomeClass,
    pub tail_retention: CompactionTailRetention,
    pub fold_boundary: CompactionFoldBoundaryPolicy,
    pub reopen_handoff_kind: ReopenHandoffKind,
}

// @table:decisions object=CheckpointCompactionLifecycle module=checkpoint_op
pub const CHECKPOINT_COMPACTION_LIFECYCLE_TABLE: &[CompactionLifecyclePolicyRow] = &[
    // AgentSave
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::AgentSave,         outcome_class: CompactionOutcomeClass::Continued, tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::ActiveContinuation },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::AgentSave,         outcome_class: CompactionOutcomeClass::Stopped,   tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::InterruptedResume },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::AgentSave,         outcome_class: CompactionOutcomeClass::Failed,    tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::InterruptedResume },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::AgentSave,         outcome_class: CompactionOutcomeClass::Succeeded, tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::CompletedDeliveryReference },
    // AutoRotation
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::AutoRotation,      outcome_class: CompactionOutcomeClass::Continued, tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::ActiveContinuation },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::AutoRotation,      outcome_class: CompactionOutcomeClass::Stopped,   tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::InterruptedResume },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::AutoRotation,      outcome_class: CompactionOutcomeClass::Failed,    tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::InterruptedResume },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::AutoRotation,      outcome_class: CompactionOutcomeClass::Succeeded, tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::CompletedDeliveryReference },
    // PendingAtomicSave
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::PendingAtomicSave, outcome_class: CompactionOutcomeClass::Continued, tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::ActiveContinuation },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::PendingAtomicSave, outcome_class: CompactionOutcomeClass::Stopped,   tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::InterruptedResume },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::PendingAtomicSave, outcome_class: CompactionOutcomeClass::Failed,    tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::InterruptedResume },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::PendingAtomicSave, outcome_class: CompactionOutcomeClass::Succeeded, tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::CompletedDeliveryReference },
    // UiStop
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::UiStop,            outcome_class: CompactionOutcomeClass::Continued, tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::ActiveContinuation },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::UiStop,            outcome_class: CompactionOutcomeClass::Stopped,   tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::InterruptedResume },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::UiStop,            outcome_class: CompactionOutcomeClass::Failed,    tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::InterruptedResume },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::UiStop,            outcome_class: CompactionOutcomeClass::Succeeded, tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::CompletedDeliveryReference },
    // Steered
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::Steered,           outcome_class: CompactionOutcomeClass::Continued, tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::ActiveContinuation },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::Steered,           outcome_class: CompactionOutcomeClass::Stopped,   tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::InterruptedResume },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::Steered,           outcome_class: CompactionOutcomeClass::Failed,    tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::InterruptedResume },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::Steered,           outcome_class: CompactionOutcomeClass::Succeeded, tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::CompletedDeliveryReference },
    // TurnEnd
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::TurnEnd,           outcome_class: CompactionOutcomeClass::Continued, tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::ActiveContinuation },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::TurnEnd,           outcome_class: CompactionOutcomeClass::Stopped,   tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::InterruptedResume },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::TurnEnd,           outcome_class: CompactionOutcomeClass::Failed,    tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::InterruptedResume },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::TurnEnd,           outcome_class: CompactionOutcomeClass::Succeeded, tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::CompletedDeliveryReference },
    // TaskClose
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::TaskClose,         outcome_class: CompactionOutcomeClass::Continued, tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::ActiveContinuation },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::TaskClose,         outcome_class: CompactionOutcomeClass::Stopped,   tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::InterruptedResume },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::TaskClose,         outcome_class: CompactionOutcomeClass::Failed,    tail_retention: CompactionTailRetention::KeepRecentLiveSteps,  fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::InterruptedResume },
    CompactionLifecyclePolicyRow { trigger: CompactionLifecycleTrigger::TaskClose,         outcome_class: CompactionOutcomeClass::Succeeded, tail_retention: CompactionTailRetention::DropOnCompletedClose, fold_boundary: CompactionFoldBoundaryPolicy::KeepUnchanged,                   reopen_handoff_kind: ReopenHandoffKind::CompletedDeliveryReference },
];

pub fn evaluate_compaction_lifecycle_policy(
    trigger: CompactionLifecycleTrigger,
    outcome: &str,
) -> CompactionLifecyclePolicyRow {
    let outcome_class = classify_compaction_outcome(outcome);
    *pipeline_runtime::operators::lut::lookup_unique(CHECKPOINT_COMPACTION_LIFECYCLE_TABLE, |r| {
        r.trigger == trigger && r.outcome_class == outcome_class
    })
    .expect("total CHECKPOINT_COMPACTION_LIFECYCLE_TABLE")
}

/// Resolves the checkpoint ID strictly preceding `new_ckpt_id` on the active spine so
/// `turn.compacted` never folds the newly created checkpoint itself into a 1-line title.
pub fn resolve_previous_checkpoint_id_before<'a>(
    checkpoints: &'a [CheckpointData],
    new_ckpt_id: &str,
) -> Option<&'a str> {
    let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(
        checkpoints,
        Some(new_ckpt_id),
    );
    let pos = lineage
        .active_spine
        .iter()
        .position(|c| c.checkpoint_id == new_ckpt_id)?;
    let prev_id = pos
        .checked_sub(1)
        .map(|prev| lineage.active_spine[prev].checkpoint_id.as_str())?;
    checkpoints
        .iter()
        .find(|c| c.checkpoint_id == prev_id)
        .map(|c| c.checkpoint_id.as_str())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStopTrigger {
    PendingAtomicSave,
    UiStop,
    TaskClose,
    TurnEnd,
    Steered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStopCompactionExecution {
    SyncBeforeFinalize,
    PersistPendingThenAsync,
    SkipPreserveLiveBelowWatermark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnStopCompactionPolicyRow {
    pub trigger: TurnStopTrigger,
    pub close_tasks: bool,
    pub needs_semantic_compaction: bool,
    pub execution: TurnStopCompactionExecution,
    pub initial_status: ha_types::CheckpointCompactionStatus,
    pub clear_live_turn_context: bool,
    pub enforce_pre_reopen_barrier: bool,
}

// @table:decisions object=TurnStopCompactionPolicy module=checkpoint_op
pub const TURN_STOP_COMPACTION_POLICY_TABLE: &[TurnStopCompactionPolicyRow] = &[
    // PendingAtomicSave (all 4 combos): flush synchronously before finalize.
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::PendingAtomicSave, close_tasks: false, needs_semantic_compaction: false, execution: TurnStopCompactionExecution::SyncBeforeFinalize,             initial_status: ha_types::CheckpointCompactionStatus::Pending,        clear_live_turn_context: true,  enforce_pre_reopen_barrier: true  },
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::PendingAtomicSave, close_tasks: false, needs_semantic_compaction: true,  execution: TurnStopCompactionExecution::SyncBeforeFinalize,             initial_status: ha_types::CheckpointCompactionStatus::Pending,        clear_live_turn_context: true,  enforce_pre_reopen_barrier: true  },
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::PendingAtomicSave, close_tasks: true,  needs_semantic_compaction: false, execution: TurnStopCompactionExecution::SyncBeforeFinalize,             initial_status: ha_types::CheckpointCompactionStatus::Pending,        clear_live_turn_context: true,  enforce_pre_reopen_barrier: true  },
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::PendingAtomicSave, close_tasks: true,  needs_semantic_compaction: true,  execution: TurnStopCompactionExecution::SyncBeforeFinalize,             initial_status: ha_types::CheckpointCompactionStatus::Pending,        clear_live_turn_context: true,  enforce_pre_reopen_barrier: true  },
    // UiStop (all 4 combos): persist Pending immediately, clear live context, compact async.
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::UiStop,            close_tasks: false, needs_semantic_compaction: false, execution: TurnStopCompactionExecution::PersistPendingThenAsync,        initial_status: ha_types::CheckpointCompactionStatus::Pending,        clear_live_turn_context: true,  enforce_pre_reopen_barrier: true  },
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::UiStop,            close_tasks: false, needs_semantic_compaction: true,  execution: TurnStopCompactionExecution::PersistPendingThenAsync,        initial_status: ha_types::CheckpointCompactionStatus::Pending,        clear_live_turn_context: true,  enforce_pre_reopen_barrier: true  },
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::UiStop,            close_tasks: true,  needs_semantic_compaction: false, execution: TurnStopCompactionExecution::PersistPendingThenAsync,        initial_status: ha_types::CheckpointCompactionStatus::Pending,        clear_live_turn_context: true,  enforce_pre_reopen_barrier: true  },
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::UiStop,            close_tasks: true,  needs_semantic_compaction: true,  execution: TurnStopCompactionExecution::PersistPendingThenAsync,        initial_status: ha_types::CheckpointCompactionStatus::Pending,        clear_live_turn_context: true,  enforce_pre_reopen_barrier: true  },
    // TaskClose: compact async when needed; clear live context always.
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::TaskClose,         close_tasks: false, needs_semantic_compaction: false, execution: TurnStopCompactionExecution::SkipPreserveLiveBelowWatermark, initial_status: ha_types::CheckpointCompactionStatus::MechanicalOnly, clear_live_turn_context: true,  enforce_pre_reopen_barrier: false },
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::TaskClose,         close_tasks: false, needs_semantic_compaction: true,  execution: TurnStopCompactionExecution::PersistPendingThenAsync,        initial_status: ha_types::CheckpointCompactionStatus::Pending,        clear_live_turn_context: true,  enforce_pre_reopen_barrier: true  },
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::TaskClose,         close_tasks: true,  needs_semantic_compaction: false, execution: TurnStopCompactionExecution::SkipPreserveLiveBelowWatermark, initial_status: ha_types::CheckpointCompactionStatus::MechanicalOnly, clear_live_turn_context: true,  enforce_pre_reopen_barrier: false },
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::TaskClose,         close_tasks: true,  needs_semantic_compaction: true,  execution: TurnStopCompactionExecution::PersistPendingThenAsync,        initial_status: ha_types::CheckpointCompactionStatus::Pending,        clear_live_turn_context: true,  enforce_pre_reopen_barrier: true  },
    // TurnEnd: compact async when needed; keep live context when already freshly compacted.
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::TurnEnd,           close_tasks: false, needs_semantic_compaction: false, execution: TurnStopCompactionExecution::SkipPreserveLiveBelowWatermark, initial_status: ha_types::CheckpointCompactionStatus::MechanicalOnly, clear_live_turn_context: false, enforce_pre_reopen_barrier: false },
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::TurnEnd,           close_tasks: false, needs_semantic_compaction: true,  execution: TurnStopCompactionExecution::PersistPendingThenAsync,        initial_status: ha_types::CheckpointCompactionStatus::Pending,        clear_live_turn_context: true,  enforce_pre_reopen_barrier: true  },
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::TurnEnd,           close_tasks: true,  needs_semantic_compaction: false, execution: TurnStopCompactionExecution::SkipPreserveLiveBelowWatermark, initial_status: ha_types::CheckpointCompactionStatus::MechanicalOnly, clear_live_turn_context: false, enforce_pre_reopen_barrier: false },
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::TurnEnd,           close_tasks: true,  needs_semantic_compaction: true,  execution: TurnStopCompactionExecution::PersistPendingThenAsync,        initial_status: ha_types::CheckpointCompactionStatus::Pending,        clear_live_turn_context: true,  enforce_pre_reopen_barrier: true  },
    // Steered: preserve live context below watermark when not closing tasks; otherwise compact async.
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::Steered,           close_tasks: false, needs_semantic_compaction: false, execution: TurnStopCompactionExecution::SkipPreserveLiveBelowWatermark, initial_status: ha_types::CheckpointCompactionStatus::MechanicalOnly, clear_live_turn_context: false, enforce_pre_reopen_barrier: false },
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::Steered,           close_tasks: false, needs_semantic_compaction: true,  execution: TurnStopCompactionExecution::SkipPreserveLiveBelowWatermark, initial_status: ha_types::CheckpointCompactionStatus::MechanicalOnly, clear_live_turn_context: false, enforce_pre_reopen_barrier: false },
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::Steered,           close_tasks: true,  needs_semantic_compaction: false, execution: TurnStopCompactionExecution::PersistPendingThenAsync,        initial_status: ha_types::CheckpointCompactionStatus::Pending,        clear_live_turn_context: true,  enforce_pre_reopen_barrier: true  },
    TurnStopCompactionPolicyRow { trigger: TurnStopTrigger::Steered,           close_tasks: true,  needs_semantic_compaction: true,  execution: TurnStopCompactionExecution::PersistPendingThenAsync,        initial_status: ha_types::CheckpointCompactionStatus::Pending,        clear_live_turn_context: true,  enforce_pre_reopen_barrier: true  },
];

pub fn evaluate_turn_stop_compaction_policy(
    trigger: TurnStopTrigger,
    close_tasks: bool,
    needs_semantic_compaction: bool,
) -> TurnStopCompactionPolicyRow {
    *appsdk_table_engine::find_rule(TURN_STOP_COMPACTION_POLICY_TABLE, |r| {
        r.trigger == trigger
            && r.close_tasks == close_tasks
            && r.needs_semantic_compaction == needs_semantic_compaction
    })
    .expect("unique table rule")
    .expect("total TURN_STOP_COMPACTION_POLICY_TABLE")
}

impl TurnStopCompactionPolicyRow {
    /// Only the target's own live stream can await the synchronous save.
    pub fn execution_for_owner(self, owns_stream: bool) -> TurnStopCompactionExecution {
        use TurnStopCompactionExecution::*;
        // @table:decisions object=TurnStopExecutionOwner module=checkpoint_op
        const OWNER_TABLE: &[(TurnStopCompactionExecution, bool, TurnStopCompactionExecution)] = &[
            (SyncBeforeFinalize, true, SyncBeforeFinalize),
            (SyncBeforeFinalize, false, PersistPendingThenAsync),
            (PersistPendingThenAsync, true, PersistPendingThenAsync),
            (PersistPendingThenAsync, false, PersistPendingThenAsync),
            (SkipPreserveLiveBelowWatermark, true, SkipPreserveLiveBelowWatermark),
            (SkipPreserveLiveBelowWatermark, false, SkipPreserveLiveBelowWatermark),
        ];
        appsdk_table_engine::find_rule(OWNER_TABLE, |r| (r.0, r.1) == (self.execution, owns_stream))
            .expect("unique execution owner")
            .expect("total execution owner table")
            .2
    }

    pub fn lifecycle_trigger(self) -> CompactionLifecycleTrigger {
        use CompactionLifecycleTrigger as Lifecycle;
        use TurnStopTrigger as Stop;
        // @table:decisions object=TurnStopLifecycleTrigger module=checkpoint_op
        const TRIGGER_TABLE: &[(Stop, Lifecycle)] = &[
            (Stop::PendingAtomicSave, Lifecycle::PendingAtomicSave),
            (Stop::TaskClose, Lifecycle::TaskClose),
            (Stop::TurnEnd, Lifecycle::TurnEnd),
            (Stop::UiStop, Lifecycle::UiStop),
            (Stop::Steered, Lifecycle::Steered),
        ];
        appsdk_table_engine::find_rule(TRIGGER_TABLE, |r| r.0 == self.trigger)
            .expect("unique lifecycle trigger")
            .expect("total lifecycle trigger table")
            .1
    }
}

/// Determines whether stopping a turn requires semantic compaction to avoid carrying forward
/// stale pre-compaction artifacts or uncompacted tool spans.
/// Returns `false` when a fresh `Compacted` checkpoint sits at the tip of the active spine
/// with zero intervening `tool.call` entries and the outcome is not `"stopped"`.
pub fn needs_turn_stop_semantic_compaction(
    snap: &TaskSnapshot,
    entries: &[ha_types::JournalEntry],
    outcome: &str,
    has_pending_atomic_save: bool,
) -> bool {
    if has_pending_atomic_save || outcome.eq_ignore_ascii_case("stopped") {
        return true;
    }
    let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(
        &snap.checkpoints,
        snap.active_checkpoint_id.as_deref(),
    );
    let Some(last_compacted_pos) = lineage
        .active_spine
        .iter()
        .rposition(|c| c.compaction_status == ha_types::CheckpointCompactionStatus::Compacted)
    else {
        return entries.iter().any(|e| e.kind == "tool.call")
            || !lineage.active_spine.is_empty();
    };
    if last_compacted_pos + 1 < lineage.active_spine.len() {
        return true;
    }
    let compacted_to_seq = lineage.active_spine[last_compacted_pos]
        .journal_to_seq
        .unwrap_or(0);
    entries
        .iter()
        .any(|e| e.seq > compacted_to_seq && e.kind == "tool.call")
}

/// Slices `active_spine` starting at the most recent `Compacted` checkpoint so pruned
/// stale artifacts and deduplicated `key_facts` can never be resurrected by older entries.
pub(crate) fn semantic_compaction_spine_floor<'a>(
    active_spine: &'a [&'a CheckpointData],
) -> &'a [&'a CheckpointData] {
    let floor = active_spine
        .iter()
        .rposition(|c| c.compaction_status == ha_types::CheckpointCompactionStatus::Compacted)
        .unwrap_or(0);
    &active_spine[floor..]
}
pub const AGENT_SAVE_VERBATIM_RECENT_STEPS: usize = 3;
pub const AGENT_SAVE_MIN_COMPACT_TOKENS: usize = 16_000;
pub const AGENT_SAVE_MIN_COMPACT_SPAN_STEPS: usize = 5;
pub const AGENT_SAVE_MAX_RETAINED_TAIL_TOKENS: usize = 10_000;
pub const AGENT_SAVE_OLDER_STEP_TOOL_FOLD_THRESHOLD_CHARS: usize = 1_200;
pub const AGENT_SAVE_OLDER_STEP_TOOL_FOLD_HEAD_CHARS: usize = 460;
pub const AGENT_SAVE_OLDER_STEP_TOOL_FOLD_TAIL_CHARS: usize = 280;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentSaveExecutionMode {
    AtomicLlmSummarizeAndCompact,
    DirectSaveAndReset,
    DirectArchiveOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentSaveExecutionModeRule {
    pub in_live_turn_loop: bool,
    pub explicit_archive_only: bool,
    pub explicit_compact: Option<bool>,
    pub has_structured_payload: Option<bool>,
    pub has_verified_facts: Option<bool>,
    pub below_min_compact_watermark: Option<bool>,
    pub mode: AgentSaveExecutionMode,
}

// @table:decisions object=AgentSaveExecutionMode module=checkpoint_op
pub const AGENT_SAVE_EXECUTION_MODE_TABLE: &[AgentSaveExecutionModeRule] = &[
    AgentSaveExecutionModeRule {
        in_live_turn_loop: true,
        explicit_archive_only: true,
        explicit_compact: None,
        has_structured_payload: None,
        has_verified_facts: None,
        below_min_compact_watermark: None,
        mode: AgentSaveExecutionMode::DirectArchiveOnly,
    },
    AgentSaveExecutionModeRule {
        in_live_turn_loop: true,
        explicit_archive_only: false,
        explicit_compact: Some(false),
        has_structured_payload: Some(true),
        has_verified_facts: None,
        below_min_compact_watermark: Some(true),
        mode: AgentSaveExecutionMode::DirectArchiveOnly,
    },
    AgentSaveExecutionModeRule {
        in_live_turn_loop: true,
        explicit_archive_only: false,
        explicit_compact: None,
        has_structured_payload: Some(true),
        has_verified_facts: Some(true),
        below_min_compact_watermark: None,
        mode: AgentSaveExecutionMode::DirectSaveAndReset,
    },
    AgentSaveExecutionModeRule {
        in_live_turn_loop: true,
        explicit_archive_only: false,
        explicit_compact: None,
        has_structured_payload: None,
        has_verified_facts: None,
        below_min_compact_watermark: None,
        mode: AgentSaveExecutionMode::AtomicLlmSummarizeAndCompact,
    },
    AgentSaveExecutionModeRule {
        in_live_turn_loop: false,
        explicit_archive_only: true,
        explicit_compact: None,
        has_structured_payload: None,
        has_verified_facts: None,
        below_min_compact_watermark: None,
        mode: AgentSaveExecutionMode::DirectArchiveOnly,
    },
    AgentSaveExecutionModeRule {
        in_live_turn_loop: false,
        explicit_archive_only: false,
        explicit_compact: None,
        has_structured_payload: None,
        has_verified_facts: None,
        below_min_compact_watermark: None,
        mode: AgentSaveExecutionMode::DirectSaveAndReset,
    },
];

/// Resolves how `checkpoint.save` executes based on live-turn context, explicit `compact` flag,
/// structured payload presence (`title + conclusion`), `verifiedFacts` presence, and `<16K / <5-step` watermark gating.
pub fn resolve_agent_save_execution_mode_with_facts(
    in_live_turn_loop: bool,
    explicit_archive_only: bool,
    explicit_compact: bool,
    has_structured_payload: bool,
    has_verified_facts: bool,
    below_min_compact_watermark: bool,
) -> AgentSaveExecutionMode {
    let matches_opt = |rule: Option<bool>, actual: bool| rule.is_none_or(|r| r == actual);
    let row = appsdk_table_engine::ordered(AGENT_SAVE_EXECUTION_MODE_TABLE, |r| {
        r.in_live_turn_loop == in_live_turn_loop
            && r.explicit_archive_only == explicit_archive_only
            && matches_opt(r.explicit_compact, explicit_compact)
            && matches_opt(r.has_structured_payload, has_structured_payload)
            && matches_opt(r.has_verified_facts, has_verified_facts)
            && matches_opt(r.below_min_compact_watermark, below_min_compact_watermark)
    })
    .expect("AGENT_SAVE_EXECUTION_MODE_TABLE covers all combinations");
    row.mode
}

/// Backwards-compatible resolver when `verifiedFacts` presence is not explicitly supplied.
pub fn resolve_agent_save_execution_mode(
    in_live_turn_loop: bool,
    explicit_archive_only: bool,
    explicit_compact: bool,
    has_structured_payload: bool,
    below_min_compact_watermark: bool,
) -> AgentSaveExecutionMode {
    resolve_agent_save_execution_mode_with_facts(
        in_live_turn_loop,
        explicit_archive_only,
        explicit_compact,
        has_structured_payload,
        false,
        below_min_compact_watermark,
    )
}

/// One historical checkpoint 3-tier backfill record returned by the model during
/// auto-compaction or standalone batch backfill.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StructuredCheckpointBackfillItem {
    #[serde(alias = "id", alias = "checkpoint_id")]
    pub checkpoint_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default, alias = "foldedSummary", alias = "compactSummary")]
    pub summary: Option<String>,
    #[serde(default, alias = "fullDetail", alias = "fullText")]
    pub detail: Option<String>,
}

/// Structured JSON payload emitted by the atomic `checkpoint.save` / auto-compaction LLM turn.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct StructuredCheckpointSummary {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default, alias = "foldedSummary", alias = "compactSummary")]
    pub summary: Option<String>,
    #[serde(default)]
    pub conclusion: Option<String>,
    #[serde(default, alias = "fullDetail", alias = "fullText")]
    pub detail: Option<String>,
    #[serde(default, alias = "verifiedFacts", alias = "keyFacts", alias = "key_facts")]
    pub verified_facts: Vec<String>,
    #[serde(default)]
    pub artifacts: Vec<String>,
    #[serde(default, alias = "nextGoal")]
    pub next_goal: Option<String>,
    #[serde(default, alias = "errorsAndCorrections")]
    pub errors_and_corrections: Vec<String>,
    #[serde(default, alias = "criticalContext")]
    pub critical_context: Vec<String>,
    #[serde(
        default,
        alias = "checkpointBackfills",
        alias = "backfillCheckpoints",
        alias = "backfills"
    )]
    pub checkpoint_backfills: Vec<StructuredCheckpointBackfillItem>,
}

impl StructuredCheckpointSummary {
    fn tier_text<'a>(primary: Option<&'a str>, conclusion: Option<&'a str>) -> Option<&'a str> {
        primary
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                conclusion
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
    }

    /// Tier 2 folded summary (~150-500 chars), preferring explicit `summary` over `conclusion`.
    pub fn tier2_summary(&self) -> Option<&str> {
        Self::tier_text(self.summary.as_deref(), self.conclusion.as_deref())
    }

    /// Tier 3 full detail text, preferring explicit `detail` over `conclusion`.
    pub fn tier3_detail(&self) -> Option<&str> {
        Self::tier_text(self.detail.as_deref(), self.conclusion.as_deref())
    }
}

/// Completeness audit for a single checkpoint's 3-tier structure:
/// Tier 1 (`title`: minimal anchor), Tier 2 (`summary`: folded concise summary),
/// Tier 3 (`detail`: full lossless original text / structured facts).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointThreeTierAudit {
    pub has_minimal_title: bool,
    pub has_folded_summary: bool,
    pub has_full_detail: bool,
    pub is_complete: bool,
}

impl CheckpointThreeTierAudit {
    pub fn missing_tier_labels(self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        if !self.has_minimal_title {
            missing.push("title(1段最小概要)");
        }
        if !self.has_folded_summary {
            missing.push("summary(2段折叠概要)");
        }
        if !self.has_full_detail {
            missing.push("detail(3段完整原文)");
        }
        missing
    }
}

pub const CHECKPOINT_TIER1_MAX_CHARS: usize = 60;
pub const CHECKPOINT_TIER2_MIN_CHARS: usize = 40;
pub const CHECKPOINT_TIER2_MAX_CHARS: usize = 800;

const GENERIC_TIER1_PLACEHOLDERS: &[&str] = &[
    "checkpoint",
    "continued",
    "yield",
    "yield.",
    "progress",
    "stage progress",
    "stopped",
    "done",
];

const CHECKPOINT_THREE_TIER_DUMP_MARKERS: &[&str] = &[
    "### 已读文件与代码检索索引",
    "### 已写/已改文件索引",
    "<task-target-spec",
];

/// Audits whether a `CheckpointData` already carries all three independent semantic tiers.
pub fn audit_checkpoint_three_tier(ckpt: &CheckpointData) -> CheckpointThreeTierAudit {
    let title = ckpt.title.trim();
    let title_chars = title.chars().count();
    let title_lower = title.to_ascii_lowercase();
    let has_minimal_title = !title.is_empty()
        && title_chars <= CHECKPOINT_TIER1_MAX_CHARS
        && !GENERIC_TIER1_PLACEHOLDERS.contains(&title_lower.as_str());

    let summary = ckpt.summary.trim();
    let summary_chars = summary.chars().count();
    let summary_has_dump = CHECKPOINT_THREE_TIER_DUMP_MARKERS
        .iter()
        .any(|marker| summary.contains(marker));
    let has_folded_summary = !summary.is_empty()
        && summary != title
        && (CHECKPOINT_TIER2_MIN_CHARS..=CHECKPOINT_TIER2_MAX_CHARS).contains(&summary_chars)
        && !summary_has_dump;

    let detail = ckpt.detail.trim();
    let has_detail_text = !detail.is_empty() && detail.chars().count() > title_chars;
    let has_compressed_substance = ckpt.compressed.as_ref().is_some_and(|c| {
        let has_facts = c.key_facts.iter().any(|f| !f.trim().is_empty());
        let has_artifacts = c.artifacts.iter().any(|a| !a.trim().is_empty());
        let has_result = c
            .result
            .as_deref()
            .map(str::trim)
            .is_some_and(|r| !r.is_empty() && r != title);
        has_facts || has_artifacts || has_result
    });
    let has_full_detail = has_detail_text || has_compressed_substance;

    CheckpointThreeTierAudit {
        has_minimal_title,
        has_folded_summary,
        has_full_detail,
        is_complete: has_minimal_title && has_folded_summary && has_full_detail,
    }
}

/// Returns all active-spine checkpoints that are missing one or more of the 3 semantic tiers.
pub fn collect_incomplete_three_tier_checkpoints<'a>(
    checkpoints: &'a [CheckpointData],
) -> Vec<&'a CheckpointData> {
    let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(checkpoints, None);
    lineage
        .active_spine
        .into_iter()
        .filter(|c| !audit_checkpoint_three_tier(c).is_complete)
        .collect()
}

fn clean_non_empty_lines(items: Vec<String>) -> Vec<String> {
    items
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn clean_opt_string(opt: Option<String>) -> Option<String> {
    opt.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn clean_backfill_items(
    items: Vec<StructuredCheckpointBackfillItem>,
) -> Vec<StructuredCheckpointBackfillItem> {
    items
        .into_iter()
        .filter_map(|mut item| {
            item.checkpoint_id = item.checkpoint_id.trim().to_string();
            item.title = clean_opt_string(item.title);
            item.summary = clean_opt_string(item.summary);
            item.detail = clean_opt_string(item.detail);
            let has_field =
                item.title.is_some() || item.summary.is_some() || item.detail.is_some();
            (!item.checkpoint_id.is_empty() && has_field).then_some(item)
        })
        .collect()
}

/// Parses a structured JSON checkpoint summary (allowing optional markdown code fences or
/// surrounding whitespace). Returns `None` if input is plain text or contains no useful fields.
pub fn parse_structured_checkpoint_summary(raw: &str) -> Option<StructuredCheckpointSummary> {
    let trimmed = raw.trim();
    let stripped = if let Some(rest) = trimmed.strip_prefix("```") {
        let after_lang = rest
            .split_once('\n')
            .map(|(_, body)| body)
            .unwrap_or(rest);
        after_lang.trim().strip_suffix("```").unwrap_or(after_lang).trim()
    } else {
        trimmed
    };
    let start = stripped.find('{')?;
    let end = stripped.rfind('}')?;
    if end <= start {
        return None;
    }
    let mut parsed: StructuredCheckpointSummary =
        serde_json::from_str(&stripped[start..=end]).ok()?;
    parsed.title = clean_opt_string(parsed.title);
    parsed.summary = clean_opt_string(parsed.summary);
    parsed.conclusion = clean_opt_string(parsed.conclusion);
    parsed.detail = clean_opt_string(parsed.detail);
    parsed.next_goal = clean_opt_string(parsed.next_goal);
    parsed.verified_facts = clean_non_empty_lines(parsed.verified_facts);
    parsed.artifacts = clean_non_empty_lines(parsed.artifacts);
    parsed.errors_and_corrections = clean_non_empty_lines(parsed.errors_and_corrections);
    parsed.critical_context = clean_non_empty_lines(parsed.critical_context);
    parsed.checkpoint_backfills = clean_backfill_items(parsed.checkpoint_backfills);
    let has_any = parsed.title.is_some()
        || parsed.summary.is_some()
        || parsed.conclusion.is_some()
        || parsed.detail.is_some()
        || parsed.next_goal.is_some()
        || !parsed.verified_facts.is_empty()
        || !parsed.artifacts.is_empty()
        || !parsed.checkpoint_backfills.is_empty();
    has_any.then_some(parsed)
}
pub const ACTIVE_GOAL_ANCHOR_TAG: &str = "<active-goal-anchor>";
pub const MAX_CHECKPOINT_KEY_FACTS: usize = 128;
pub const MAX_CHECKPOINT_ARTIFACTS: usize = 64;
pub const MAX_CHECKPOINT_LOOKUP_HISTORY: usize = 64;
pub const MAX_DETAIL_DIFF_LINES_PER_FILE: usize = 30;
pub const MAX_DETAIL_DIFF_TOTAL_LINES: usize = 120;
pub const MAX_CHECKPOINT_TAGS: usize = 24;

/// Normalizes a checkpoint tag:
/// - Strips leading `#` and whitespace
/// - Normalizes `goal:` / `proj:` / `ticket:` / `task:` prefixes to lowercase
/// - Converts `"任务A"` or short 1-2 char task codes (`"A"`, `"B"`, `"A1"`) into `"goal:<code >"`
pub fn normalize_checkpoint_tag(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('#').trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((prefix, suffix)) = trimmed.split_once(':') {
        let lower = prefix.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "goal" | "proj" | "ticket" | "task") {
            let suffix = suffix.trim();
            if !suffix.is_empty() {
                return Some(format!("{lower}:{suffix}"));
            }
        }
    }
    if let Some(rest) = trimmed.strip_prefix("任务") {
        let suffix = rest.trim();
        if !suffix.is_empty() {
            return Some(format!("goal:{suffix}"));
        }
    }
    if trimmed.len() <= 2 && trimmed.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Some(format!("goal:{trimmed}"));
    }
    Some(trimmed.to_string())
}

/// Maps terminal checkpoint outcomes to canonical completion status tags so completed tasks
/// are immediately searchable via `tags=["status:completed"]`.
pub fn outcome_status_auto_tag(outcome: &str) -> Option<&'static str> {
    match outcome.trim().to_ascii_lowercase().as_str() {
        "succeeded" | "completed" | "done" | "ok" => Some("status:completed"),
        "failed" | "error" => Some("status:failed"),
        "stopped" | "cancelled" | "canceled" => Some("status:stopped"),
        _ => None,
    }
}

/// Normalizes a `turn.end` checkpoint outcome so delegated/incomplete handoffs never persist as
/// `"succeeded"` (`CompletedDeliveryReference` / `status:completed`).
pub fn resolve_turn_end_checkpoint_outcome(
    admitted_outcome: &str,
    delivery_outcome: Option<ha_types::DeliveryOutcome>,
    goals_done: Option<bool>,
) -> String {
    let outcome_is_succeeded = admitted_outcome.trim().eq_ignore_ascii_case("succeeded");
    let is_handed_off = delivery_outcome == Some(ha_types::DeliveryOutcome::HandedOff);
    let goals_explicitly_incomplete = goals_done == Some(false)
        && delivery_outcome != Some(ha_types::DeliveryOutcome::VerifiedDelivered);

    // @table:decisions object=TurnEndCheckpointOutcome module=checkpoint_op
    const TURN_END_CHECKPOINT_OUTCOME_TABLE: &[(bool, bool, bool, bool)] = &[
        (true, true, true, true),
        (true, true, false, true),
        (true, false, true, true),
        (true, false, false, false),
        (false, true, true, false),
        (false, true, false, false),
        (false, false, true, false),
        (false, false, false, false),
    ];
    let downgrade_to_continued = appsdk_table_engine::find_rule(
        TURN_END_CHECKPOINT_OUTCOME_TABLE,
        |row| {
            row.0 == outcome_is_succeeded
                && row.1 == is_handed_off
                && row.2 == goals_explicitly_incomplete
        },
    )
    .expect("TURN_END_CHECKPOINT_OUTCOME_TABLE must stay unique")
    .expect("total TURN_END_CHECKPOINT_OUTCOME_TABLE")
    .3;
    if downgrade_to_continued {
        "continued".to_string()
    } else {
        admitted_outcome.to_string()
    }
}

/// Normalizes model-supplied tags + optional `explicit_goal_id`, and automatically appends
/// kernel-verified fallback tags (`proj:<projectId>`, `ticket:<ticketId>`, `task:<taskId>`,
/// plus unambiguous sole active portfolio `goal:<id>` when no `goal:*` tag was specified).
pub fn enrich_checkpoint_tags(
    raw_tags: &[String],
    explicit_goal_id: Option<&str>,
    snap: Option<&TaskSnapshot>,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    fn push_unique(out: &mut Vec<String>, candidate: String) {
        if out.len() >= MAX_CHECKPOINT_TAGS {
            return;
        }
        let clean = candidate.trim();
        if clean.is_empty() {
            return;
        }
        if !out.iter().any(|existing| existing.eq_ignore_ascii_case(clean)) {
            out.push(clean.to_string());
        }
    }

    if let Some(gid) = explicit_goal_id {
        let norm = ha_types::normalize_goal_short_tag(gid);
        if !norm.is_empty() {
            push_unique(&mut out, norm);
        }
    }
    for raw in raw_tags {
        if let Some(norm) = normalize_checkpoint_tag(raw) {
            push_unique(&mut out, norm);
        }
    }

    if let Some(s) = snap {
        let has_goal_tag = out
            .iter()
            .any(|t| t.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("goal:")));
        if !has_goal_tag {
            let active_goals = crate::goal_patch_op::active_portfolio_goal_ids(&s.goal_patches);
            if active_goals.len() == 1 {
                push_unique(&mut out, active_goals[0].clone());
            }
        }
        if let Some(pid) = s.project_id.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            push_unique(&mut out, format!("proj:{pid}"));
        }
        if let Some(tk) = s.ticket_id.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            push_unique(&mut out, format!("ticket:{tk}"));
        }
        let tid = s.task_id.trim();
        if !tid.is_empty() {
            push_unique(&mut out, format!("task:{tid}"));
        }
    }
    out
}

fn single_tag_matches(ckpt_tags: &[String], raw_query_tag: &str) -> bool {
    let q_trim = raw_query_tag.trim().trim_start_matches('#').trim();
    if q_trim.is_empty() {
        return true;
    }
    let norm_opt = normalize_checkpoint_tag(q_trim);
    let goal_alt = ha_types::normalize_goal_short_tag(q_trim);
    ckpt_tags.iter().any(|ct| {
        ct.eq_ignore_ascii_case(q_trim)
            || norm_opt
                .as_deref()
                .is_some_and(|n| ct.eq_ignore_ascii_case(n))
            || (!goal_alt.is_empty() && ct.eq_ignore_ascii_case(&goal_alt))
    })
}

/// Evaluates whether `ckpt_tags` matches `query_tags` (`match_all = false` => OR union across e.g. `["goal:A", "goal:B"]`;
/// `match_all = true` => AND intersection). Empty `query_tags` always returns `true`.
pub fn checkpoint_matches_tag_filter(
    ckpt_tags: &[String],
    query_tags: &[String],
    match_all: bool,
) -> bool {
    let clean_queries: Vec<&str> = query_tags
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if clean_queries.is_empty() {
        return true;
    }
    if match_all {
        clean_queries.iter().all(|q| single_tag_matches(ckpt_tags, q))
    } else {
        clean_queries.iter().any(|q| single_tag_matches(ckpt_tags, q))
    }
}
const STOP_PROCESS_PLACEHOLDER: &str = "停止本轮执行并写入收口 checkpoint";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LookupToolKind {
    File,
    Code,
    Exec,
}

struct LookupToolSpec {
    tool: &'static str,
    kind: LookupToolKind,
}

const LOOKUP_TOOL_SPEC_TABLE: &[LookupToolSpec] = &[
    LookupToolSpec { tool: "read_file", kind: LookupToolKind::File },
    LookupToolSpec { tool: "file.read", kind: LookupToolKind::File },
    LookupToolSpec { tool: "read_image", kind: LookupToolKind::File },
    LookupToolSpec { tool: "edit_file", kind: LookupToolKind::File },
    LookupToolSpec { tool: "file.edit", kind: LookupToolKind::File },
    LookupToolSpec { tool: "write_file", kind: LookupToolKind::File },
    LookupToolSpec { tool: "file.write", kind: LookupToolKind::File },
    LookupToolSpec { tool: "apply_patch", kind: LookupToolKind::File },
    LookupToolSpec { tool: "fs.op", kind: LookupToolKind::File },
    LookupToolSpec { tool: "fs.multi_edit", kind: LookupToolKind::File },
    LookupToolSpec { tool: "fs.regex_replace", kind: LookupToolKind::File },
    LookupToolSpec { tool: "code.op", kind: LookupToolKind::Code },
    LookupToolSpec { tool: "code.search", kind: LookupToolKind::Code },
    LookupToolSpec { tool: "code.symbols", kind: LookupToolKind::Code },
    LookupToolSpec { tool: "code.calls", kind: LookupToolKind::Code },
    LookupToolSpec { tool: "code.value_flow", kind: LookupToolKind::Code },
    LookupToolSpec { tool: "code.query", kind: LookupToolKind::Code },
    LookupToolSpec { tool: "code.discover_verify", kind: LookupToolKind::Code },
    LookupToolSpec { tool: "exec_command", kind: LookupToolKind::Exec },
    LookupToolSpec { tool: "exec.op", kind: LookupToolKind::Exec },
    LookupToolSpec { tool: "remote.exec", kind: LookupToolKind::Exec },
];

fn lookup_arg_val<'a>(args: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a Value> {
    args.get(key)
        .filter(|v| !v.is_null())
        .or_else(|| args.get("params").and_then(Value::as_object).and_then(|p| p.get(key)))
        .filter(|v| !v.is_null())
}

fn lookup_arg_str<'a>(args: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    lookup_arg_val(args, key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn compact_single_line(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        collapsed
    } else {
        let mut out: String = collapsed.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn lookup_dedup_key(entry: &str) -> String {
    let trimmed = entry.trim();
    let body = if trimmed.starts_with('[') {
        trimmed
            .find("] ")
            .map(|idx| &trimmed[idx + 2..])
            .unwrap_or(trimmed)
    } else {
        trimmed
    };
    body.trim().to_lowercase()
}

/// Tags child-task `lookup_history` entries with `[task=<child_task_id> ...]` so parent
/// checkpoints keep exact `checkpoint.op(action="trace", taskId=..., seq=...)` attribution.
pub fn tag_child_lookup_history(child_task_id: &str, entries: &[String]) -> Vec<String> {
    let tid = child_task_id.trim();
    if tid.is_empty() {
        return entries.to_vec();
    }
    entries
        .iter()
        .filter_map(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            if trimmed.starts_with("[task=") {
                return Some(trimmed.to_string());
            }
            if let Some(rest) = trimmed.strip_prefix("[seq=") {
                return Some(format!("[task={tid} seq={rest}"));
            }
            Some(format!("[task={tid}] {trimmed}"))
        })
        .collect()
}

/// Normalizes a workspace file path into a canonical deduplication key (`./src/a.rs` -> `src/a.rs`,
/// collapses repeated `//`, preserves leading `/` on absolute paths).
pub fn normalize_working_set_path(raw: &str) -> String {
    let mut s = raw.trim().trim_matches('`').trim();
    while let Some(rest) = s.strip_prefix("./") {
        s = rest;
    }
    if s.is_empty() || s == "." {
        return String::new();
    }
    let is_abs = s.starts_with('/');
    let parts: Vec<&str> = s
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .collect();
    if parts.is_empty() {
        return if is_abs { "/".to_string() } else { String::new() };
    }
    let joined = parts.join("/");
    if is_abs {
        format!("/{joined}")
    } else {
        joined
    }
}

/// Appends any missing normalized file paths as lightweight `FileChangeRecord` entries so
/// written/produced files from `snap.changed_files` or child merges stay visible in manifests.
pub fn merge_changed_file_paths_into_records(
    mut existing: Vec<ha_types::FileChangeRecord>,
    extra_paths: &[String],
) -> Vec<ha_types::FileChangeRecord> {
    for fc in &mut existing {
        let norm = normalize_working_set_path(&fc.path);
        if !norm.is_empty() {
            fc.path = norm;
        }
    }
    let mut seen: BTreeMap<String, ()> = existing
        .iter()
        .map(|fc| (normalize_working_set_path(&fc.path), ()))
        .filter(|(p, _)| !p.is_empty())
        .collect();
    for raw in extra_paths {
        let path = normalize_working_set_path(raw);
        if path.is_empty() || seen.contains_key(&path) {
            continue;
        }
        seen.insert(path.clone(), ());
        existing.push(ha_types::FileChangeRecord {
            path,
            added: 0,
            removed: 0,
            diff: None,
            byte_evidence: None,
        });
    }
    existing
}

fn push_dedup_latest(out: &mut Vec<String>, seen_idx: &mut BTreeMap<String, usize>, item: String) {
    let key = lookup_dedup_key(&item);
    if key.is_empty() {
        return;
    }
    if let Some(prev_idx) = seen_idx.remove(&key) {
        out[prev_idx].clear();
    }
    let idx = out.len();
    out.push(item);
    seen_idx.insert(key, idx);
}

fn finalize_lookup_cap_with_max(entries: Vec<String>, max_entries: usize) -> Vec<String> {
    let non_empty: Vec<String> = entries
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .collect();
    let drop_n = non_empty.len().saturating_sub(max_entries);
    non_empty.into_iter().skip(drop_n).collect()
}

pub fn extract_lookup_history_from_journal(
    entries: &[ha_types::JournalEntry],
    from_seq: u64,
    to_seq: u64,
) -> Vec<String> {
    extract_lookup_history_from_journal_with_tunables(
        entries,
        from_seq,
        to_seq,
        &ha_types::ContextTunables::default(),
    )
}

pub fn extract_lookup_history_from_journal_with_tunables(
    entries: &[ha_types::JournalEntry],
    from_seq: u64,
    to_seq: u64,
    tunables: &ha_types::ContextTunables,
) -> Vec<String> {
    let mut result_seqs: BTreeMap<String, u64> = BTreeMap::new();
    for entry in entries {
        if entry.seq < from_seq || entry.seq > to_seq || entry.kind != "tool.result" {
            continue;
        }
        if let Some(cid) = entry
            .data
            .get("callId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            result_seqs.insert(cid.to_string(), entry.seq);
        }
    }

    let mut out: Vec<String> = Vec::new();
    let mut seen_idx: BTreeMap<String, usize> = BTreeMap::new();
    for entry in entries {
        if entry.seq < from_seq || entry.seq > to_seq || entry.kind != "tool.call" {
            continue;
        }
        let Some(name) = entry
            .data
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(spec) =
            appsdk_table_engine::find_rule(LOOKUP_TOOL_SPEC_TABLE, |r| r.tool == name)
                .ok()
                .flatten()
        else {
            continue;
        };
        let Some(args) = entry.data.get("arguments").and_then(Value::as_object) else {
            continue;
        };
        let (op_label, target) = match spec.kind {
            LookupToolKind::File => {
                let Some(path) = lookup_arg_str(args, "path")
                    .or_else(|| lookup_arg_str(args, "filePath"))
                else {
                    continue;
                };
                let op = if name == "fs.op" {
                    lookup_arg_str(args, "action")
                        .map(|a| format!("fs.{a}"))
                        .unwrap_or_else(|| name.to_string())
                } else {
                    name.to_string()
                };
                let start_line = lookup_arg_val(args, "startLine").and_then(Value::as_u64);
                let end_line = lookup_arg_val(args, "endLine").and_then(Value::as_u64);
                let line_suffix = match (start_line, end_line) {
                    (Some(s), Some(e)) => format!(" (L{s}-{e})"),
                    (Some(s), None) => format!(" (L{s}-)"),
                    (None, Some(e)) => format!(" (L-{e})"),
                    (None, None) => String::new(),
                };
                (op, format!("{}{line_suffix}", compact_single_line(path, 90)))
            }
            LookupToolKind::Code => {
                let op = if name == "code.op" {
                    lookup_arg_str(args, "action")
                        .map(|a| format!("code.{a}"))
                        .unwrap_or_else(|| name.to_string())
                } else {
                    name.to_string()
                };
                let primary = lookup_arg_str(args, "pattern")
                    .or_else(|| lookup_arg_str(args, "symbol"))
                    .or_else(|| lookup_arg_str(args, "query"))
                    .or_else(|| lookup_arg_str(args, "path"));
                let scope = lookup_arg_str(args, "scope");
                let target = match (primary, scope) {
                    (Some(p), Some(s)) => format!(
                        "{} @ {}",
                        compact_single_line(p, 60),
                        compact_single_line(s, 36)
                    ),
                    (Some(p), None) => compact_single_line(p, 90),
                    (None, Some(s)) => format!("@ {}", compact_single_line(s, 80)),
                    (None, None) => continue,
                };
                (op, target)
            }
            LookupToolKind::Exec => {
                let Some(cmd) = lookup_arg_str(args, "command") else {
                    continue;
                };
                (name.to_string(), compact_single_line(cmd, 80))
            }
        };
        let call_id = entry
            .data
            .get("callId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let seq_tag = match call_id.and_then(|cid| result_seqs.get(cid).copied()) {
            Some(rseq) => format!("[seq={}->{rseq}]", entry.seq),
            None => format!("[seq={}]", entry.seq),
        };
        let line = format!("{seq_tag} {op_label} {target}");
        push_dedup_latest(&mut out, &mut seen_idx, line);
    }
    finalize_lookup_cap_with_max(out, tunables.checkpoint_lookup_history_max)
}

pub fn merge_checkpoint_facts_and_artifacts_from_spine(
    active_spine: &[&CheckpointData],
    new_facts: &[String],
    new_artifacts: &[String],
) -> (Vec<String>, Vec<String>) {
    merge_checkpoint_facts_and_artifacts_from_spine_with_tunables(
        active_spine,
        new_facts,
        new_artifacts,
        &ha_types::ContextTunables::default(),
    )
}

pub fn merge_checkpoint_facts_and_artifacts_from_spine_with_tunables(
    active_spine: &[&CheckpointData],
    new_facts: &[String],
    new_artifacts: &[String],
    tunables: &ha_types::ContextTunables,
) -> (Vec<String>, Vec<String>) {
    let scoped_spine = semantic_compaction_spine_floor(active_spine);
    let mut facts_out = Vec::new();
    let mut seen_facts = BTreeMap::<String, ()>::new();
    for raw in new_facts.iter().chain(
        scoped_spine
            .iter()
            .rev()
            .filter_map(|c| c.compressed.as_ref())
            .flat_map(|comp| comp.key_facts.iter()),
    ) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_lowercase();
        if seen_facts.contains_key(&key) {
            continue;
        }
        seen_facts.insert(key, ());
        facts_out.push(trimmed.to_string());
        if facts_out.len() >= tunables.checkpoint_key_facts_max {
            break;
        }
    }

    let mut artifacts_out = Vec::new();
    let mut seen_artifacts = BTreeMap::<String, ()>::new();
    for raw in new_artifacts.iter().chain(
        scoped_spine
            .iter()
            .rev()
            .filter_map(|c| c.compressed.as_ref())
            .flat_map(|comp| comp.artifacts.iter()),
    ) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_lowercase();
        if seen_artifacts.contains_key(&key) {
            continue;
        }
        seen_artifacts.insert(key, ());
        artifacts_out.push(trimmed.to_string());
        if artifacts_out.len() >= tunables.checkpoint_artifacts_max {
            break;
        }
    }

    (facts_out, artifacts_out)
}

pub fn merge_checkpoint_facts_and_artifacts(
    parent_ckpt: Option<&CheckpointData>,
    new_facts: &[String],
    new_artifacts: &[String],
) -> (Vec<String>, Vec<String>) {
    match parent_ckpt {
        Some(parent) => {
            merge_checkpoint_facts_and_artifacts_from_spine(&[parent], new_facts, new_artifacts)
        }
        None => merge_checkpoint_facts_and_artifacts_from_spine(&[], new_facts, new_artifacts),
    }
}

pub fn merge_checkpoint_lookup_history_from_spine(
    active_spine: &[&CheckpointData],
    new_lookups: &[String],
) -> Vec<String> {
    merge_checkpoint_lookup_history_from_spine_with_tunables(
        active_spine,
        new_lookups,
        &ha_types::ContextTunables::default(),
    )
}

pub fn merge_checkpoint_lookup_history_from_spine_with_tunables(
    active_spine: &[&CheckpointData],
    new_lookups: &[String],
    tunables: &ha_types::ContextTunables,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen_idx: BTreeMap<String, usize> = BTreeMap::new();
    for ckpt in active_spine {
        for item in &ckpt.lookup_history {
            let trimmed = item.trim();
            if !trimmed.is_empty() {
                push_dedup_latest(&mut out, &mut seen_idx, trimmed.to_string());
            }
        }
    }
    for item in new_lookups {
        let trimmed = item.trim();
        if !trimmed.is_empty() {
            push_dedup_latest(&mut out, &mut seen_idx, trimmed.to_string());
        }
    }
    finalize_lookup_cap_with_max(out, tunables.checkpoint_lookup_history_max)
}

pub fn merge_checkpoint_lookup_history(
    parent_ckpt: Option<&CheckpointData>,
    new_lookups: &[String],
) -> Vec<String> {
    match parent_ckpt {
        Some(parent) => merge_checkpoint_lookup_history_from_spine(&[parent], new_lookups),
        None => merge_checkpoint_lookup_history_from_spine(&[], new_lookups),
    }
}

pub const MAX_ACTIVE_CHECKPOINT_KEY_FACTS: usize = 12;
pub const MAX_ACTIVE_CHECKPOINT_ARTIFACTS: usize = 12;

fn dedup_capped_strings(items: impl IntoIterator<Item = String>, cap: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeMap::<String, ()>::new();
    for raw in items {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_lowercase();
        if seen.contains_key(&key) {
            continue;
        }
        seen.insert(key, ());
        out.push(trimmed.to_string());
        if out.len() >= cap {
            break;
        }
    }
    out
}

/// Synthesizes current-state `key_facts` and `artifacts` without hard-concatenating prose
/// across the entire checkpoint spine:
/// - When explicit `new_facts` (`had_explicit_facts == true`) are supplied, they REPLACE
///   superseded milestone prose facts (`<= 12`).
/// - Only when `had_explicit_facts == false` (e.g. `TurnTerminal` / `steered` stop / bare handoff)
///   does it inherit the single nearest non-empty ancestor's facts (`<= 12`) after any terminal seed.
/// - Same state-replacement vs nearest-ancestor fallback applies independently to `new_artifacts`.
pub fn synthesize_checkpoint_state_facts_and_artifacts(
    active_spine: &[&CheckpointData],
    new_facts: &[String],
    had_explicit_facts: bool,
    new_artifacts: &[String],
    had_explicit_artifacts: bool,
) -> (Vec<String>, Vec<String>) {
    synthesize_checkpoint_state_facts_and_artifacts_with_tunables(
        active_spine,
        new_facts,
        had_explicit_facts,
        new_artifacts,
        had_explicit_artifacts,
        &ha_types::ContextTunables::default(),
    )
}

pub fn synthesize_checkpoint_state_facts_and_artifacts_with_tunables(
    active_spine: &[&CheckpointData],
    new_facts: &[String],
    had_explicit_facts: bool,
    new_artifacts: &[String],
    had_explicit_artifacts: bool,
    tunables: &ha_types::ContextTunables,
) -> (Vec<String>, Vec<String>) {
    let scoped_spine = semantic_compaction_spine_floor(active_spine);
    let facts_cap = tunables
        .checkpoint_key_facts_max
        .min(MAX_ACTIVE_CHECKPOINT_KEY_FACTS);
    let artifacts_cap = tunables
        .checkpoint_artifacts_max
        .min(MAX_ACTIVE_CHECKPOINT_ARTIFACTS);
    let facts_out = if had_explicit_facts {
        dedup_capped_strings(new_facts.iter().cloned(), facts_cap)
    } else {
        let nearest_parent_facts = scoped_spine
            .iter()
            .rev()
            .filter_map(|c| c.compressed.as_ref())
            .find(|comp| comp.key_facts.iter().any(|f| !f.trim().is_empty()))
            .map(|comp| comp.key_facts.as_slice())
            .unwrap_or(&[]);
        dedup_capped_strings(
            new_facts
                .iter()
                .cloned()
                .chain(nearest_parent_facts.iter().cloned()),
            facts_cap,
        )
    };

    let artifacts_out = if had_explicit_artifacts {
        dedup_capped_strings(new_artifacts.iter().cloned(), artifacts_cap)
    } else {
        let nearest_parent_artifacts = scoped_spine
            .iter()
            .rev()
            .filter_map(|c| c.compressed.as_ref())
            .find(|comp| comp.artifacts.iter().any(|a| !a.trim().is_empty()))
            .map(|comp| comp.artifacts.as_slice())
            .unwrap_or(&[]);
        dedup_capped_strings(
            new_artifacts
                .iter()
                .cloned()
                .chain(nearest_parent_artifacts.iter().cloned()),
            artifacts_cap,
        )
    };

    (facts_out, artifacts_out)
}

pub fn merge_checkpoint_file_changes_from_spine(
    active_spine: &[&CheckpointData],
    new_changes: &[ha_types::FileChangeRecord],
) -> Vec<ha_types::FileChangeRecord> {
    let mut out = Vec::new();
    let mut seen = BTreeMap::<String, ()>::new();
    for fc in new_changes.iter().chain(
        active_spine
            .iter()
            .rev()
            .filter_map(|c| c.compressed.as_ref())
            .flat_map(|comp| comp.file_changes.iter()),
    ) {
        let key = normalize_working_set_path(&fc.path);
        if key.is_empty() || seen.contains_key(&key) {
            continue;
        }
        seen.insert(key.clone(), ());
        let mut normalized = fc.clone();
        normalized.path = key;
        out.push(normalized);
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptHandoffBudgetRule {
    pub has_target_spec: bool,
    pub max_total_chars: usize,
    pub max_conclusion_chars: usize,
    pub max_active_facts: usize,
    pub max_fact_chars: usize,
    pub max_artifacts: usize,
    pub max_written_files: usize,
    pub max_read_files: usize,
    pub max_code_queries: usize,
}

// @table:decisions object=PromptHandoffBudget module=checkpoint_op
pub const PROMPT_HANDOFF_BUDGET_TABLE: &[PromptHandoffBudgetRule] = &[
    PromptHandoffBudgetRule {
        has_target_spec: true,
        max_total_chars: 4_800,
        max_conclusion_chars: 480,
        max_active_facts: 8,
        max_fact_chars: 180,
        max_artifacts: 8,
        max_written_files: 20,
        max_read_files: 20,
        max_code_queries: 6,
    },
    PromptHandoffBudgetRule {
        has_target_spec: false,
        max_total_chars: 4_800,
        max_conclusion_chars: 600,
        max_active_facts: 10,
        max_fact_chars: 200,
        max_artifacts: 10,
        max_written_files: 20,
        max_read_files: 20,
        max_code_queries: 6,
    },
];

#[derive(Debug, Clone, Default)]
pub struct WrittenFileWorkingEntry {
    pub path: String,
    pub added: usize,
    pub removed: usize,
    pub order_tick: usize,
}

#[derive(Debug, Clone, Default)]
pub struct ReadFileWorkingEntry {
    pub path: String,
    pub ranges: Vec<(u64, u64)>,
    pub open_ranges: Vec<String>,
    pub read_full: bool,
    pub latest_seq_tag: Option<String>,
    pub order_tick: usize,
}

#[derive(Debug, Clone, Default)]
pub struct PathKeyedFileWorkingSet {
    pub written_files: Vec<WrittenFileWorkingEntry>,
    pub total_written_files: usize,
    pub read_files: Vec<ReadFileWorkingEntry>,
    pub total_read_files: usize,
    pub code_queries: Vec<String>,
    pub total_code_queries: usize,
}

fn merge_line_intervals(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    if ranges.len() <= 1 {
        return ranges;
    }
    ranges.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for (s, e) in ranges {
        let hi = e.max(s);
        if let Some(last) = merged.last_mut() {
            if s <= last.1.saturating_add(1) {
                last.1 = last.1.max(hi);
                continue;
            }
        }
        merged.push((s, hi));
    }
    merged
}

fn format_merged_read_ranges(entry: &ReadFileWorkingEntry) -> String {
    let merged = merge_line_intervals(entry.ranges.clone());
    let mut parts: Vec<String> = Vec::new();
    for (idx, (s, e)) in merged.iter().enumerate() {
        if idx == 0 {
            parts.push(format!("L{s}-{e}"));
        } else {
            parts.push(format!("{s}-{e}"));
        }
    }
    for open in &entry.open_ranges {
        if !parts.contains(open) {
            parts.push(open.clone());
        }
    }
    if parts.is_empty() {
        if entry.read_full {
            " (full)".to_string()
        } else {
            String::new()
        }
    } else {
        if entry.read_full {
            parts.push("full".to_string());
        }
        format!(" ({})", parts.join(", "))
    }
}

fn parse_path_and_line_range(target: &str) -> (&str, Option<(u64, u64)>, Option<String>, bool) {
    let trimmed = target.trim();
    if let Some(idx) = trimmed.rfind(" (L") {
        if trimmed.ends_with(')') {
            let path_part = trimmed[..idx].trim();
            let range_inner = &trimmed[idx + 3..trimmed.len() - 1];
            if let Some((a, b)) = range_inner.split_once('-') {
                let a_opt = a.trim().parse::<u64>().ok();
                let b_opt = b.trim().parse::<u64>().ok();
                match (a_opt, b_opt) {
                    (Some(s), Some(e)) => return (path_part, Some((s.min(e), s.max(e))), None, false),
                    (Some(s), None) if b.trim().is_empty() => {
                        return (path_part, None, Some(format!("L{s}-")), false);
                    }
                    (None, Some(e)) if a.trim().is_empty() => {
                        return (path_part, Some((1, e)), None, false);
                    }
                    _ => {}
                }
            }
        }
    }
    (trimmed, None, None, true)
}

/// Builds a canonical-path-keyed Read & Written file working-set index across the active
/// checkpoint lineage + `current`, merging repeated/overlapping `read_file` line ranges per
/// file and excluding noisy `exec_command` / `exec.op` shell command strings.
pub fn build_path_keyed_file_working_set(
    active_spine: &[&CheckpointData],
    current: &CheckpointData,
    max_written: usize,
    max_read: usize,
    max_code_queries: usize,
) -> PathKeyedFileWorkingSet {
    let mut tick: usize = 0;
    let mut written_map: BTreeMap<String, WrittenFileWorkingEntry> = BTreeMap::new();
    let mut read_map: BTreeMap<String, ReadFileWorkingEntry> = BTreeMap::new();
    let mut code_queries: Vec<(usize, String)> = Vec::new();
    let mut code_seen: BTreeMap<String, usize> = BTreeMap::new();

    let mut ordered_ckpts: Vec<&CheckpointData> = active_spine
        .iter()
        .copied()
        .filter(|c| c.checkpoint_id != current.checkpoint_id)
        .collect();
    ordered_ckpts.push(current);

    for ckpt in ordered_ckpts {
        if let Some(comp) = ckpt.compressed.as_ref() {
            // Iterate in reverse inside each checkpoint because `file_changes` stores newest first.
            for fc in comp.file_changes.iter().rev() {
                let norm = normalize_working_set_path(&fc.path);
                if norm.is_empty() {
                    continue;
                }
                tick = tick.saturating_add(1);
                let entry = written_map.entry(norm.clone()).or_insert_with(|| WrittenFileWorkingEntry {
                    path: norm,
                    ..Default::default()
                });
                if fc.added > 0 || fc.removed > 0 || (entry.added == 0 && entry.removed == 0) {
                    entry.added = fc.added;
                    entry.removed = fc.removed;
                }
                entry.order_tick = tick;
            }
        }

        for raw_lookup in &ckpt.lookup_history {
            let trimmed = raw_lookup.trim();
            if trimmed.is_empty() {
                continue;
            }
            let (seq_tag, body) = if trimmed.starts_with('[') {
                match trimmed.find("] ") {
                    Some(idx) => (Some(trimmed[..=idx].to_string()), trimmed[idx + 2..].trim()),
                    None => (None, trimmed),
                }
            } else {
                (None, trimmed)
            };
            let Some((op, rest)) = body.split_once(char::is_whitespace) else {
                continue;
            };
            let op = op.trim();
            let rest = rest.trim();
            if rest.is_empty() {
                continue;
            }
            // Exclude noisy shell command invocations from the prompt working-set index.
            if matches!(op, "exec_command" | "exec.op" | "remote.exec") {
                continue;
            }
            if op.starts_with("code.") {
                tick = tick.saturating_add(1);
                let key = format!("{op} {rest}").to_lowercase();
                let formatted = match seq_tag {
                    Some(tag) => format!("{tag} {op} {rest}"),
                    None => format!("{op} {rest}"),
                };
                if let Some(&existing_pos) = code_seen.get(&key) {
                    code_queries[existing_pos] = (tick, formatted);
                } else {
                    let pos = code_queries.len();
                    code_queries.push((tick, formatted));
                    code_seen.insert(key, pos);
                }
                continue;
            }
            if matches!(
                op,
                "read_file" | "file.read" | "read_image" | "fs.read"
            ) {
                let (raw_path, bounded_range, open_range, is_full) = parse_path_and_line_range(rest);
                let norm = normalize_working_set_path(raw_path);
                if norm.is_empty() {
                    continue;
                }
                tick = tick.saturating_add(1);
                let entry = read_map.entry(norm.clone()).or_insert_with(|| ReadFileWorkingEntry {
                    path: norm,
                    ..Default::default()
                });
                if let Some(r) = bounded_range {
                    entry.ranges.push(r);
                }
                if let Some(or) = open_range {
                    if !entry.open_ranges.contains(&or) {
                        entry.open_ranges.push(or);
                    }
                }
                if is_full {
                    entry.read_full = true;
                }
                if seq_tag.is_some() {
                    entry.latest_seq_tag = seq_tag;
                }
                entry.order_tick = tick;
            } else if matches!(
                op,
                "edit_file"
                    | "file.edit"
                    | "write_file"
                    | "file.write"
                    | "apply_patch"
                    | "fs.write"
                    | "fs.edit"
                    | "fs.multi_edit"
                    | "fs.regex_replace"
            ) {
                let (raw_path, _, _, _) = parse_path_and_line_range(rest);
                let norm = normalize_working_set_path(raw_path);
                if !norm.is_empty() {
                    tick = tick.saturating_add(1);
                    let entry = written_map.entry(norm.clone()).or_insert_with(|| WrittenFileWorkingEntry {
                        path: norm,
                        ..Default::default()
                    });
                    entry.order_tick = tick;
                }
            }
        }
    }

    let mut written_all: Vec<WrittenFileWorkingEntry> = written_map.into_values().collect();
    written_all.sort_by(|a, b| b.order_tick.cmp(&a.order_tick).then_with(|| a.path.cmp(&b.path)));
    let total_written_files = written_all.len();
    written_all.truncate(max_written);

    let mut read_all: Vec<ReadFileWorkingEntry> = read_map.into_values().collect();
    read_all.sort_by(|a, b| b.order_tick.cmp(&a.order_tick).then_with(|| a.path.cmp(&b.path)));
    for r in &mut read_all {
        r.ranges = merge_line_intervals(std::mem::take(&mut r.ranges));
    }
    let total_read_files = read_all.len();
    read_all.truncate(max_read);

    code_queries.sort_by(|a, b| b.0.cmp(&a.0));
    let total_code_queries = code_queries.len();
    let kept_queries: Vec<String> = code_queries
        .into_iter()
        .take(max_code_queries)
        .map(|(_, q)| q)
        .collect();

    PathKeyedFileWorkingSet {
        written_files: written_all,
        total_written_files,
        read_files: read_all,
        total_read_files,
        code_queries: kept_queries,
        total_code_queries,
    }
}

fn extract_embedded_task_target_spec(detail: &str) -> (String, Option<String>) {
    let Some(start) = detail.find("<task-target-spec") else {
        return (detail.trim().to_string(), None);
    };
    let before = detail[..start].trim().to_string();
    let tail = detail[start..].trim().to_string();
    (before, (!tail.is_empty()).then_some(tail))
}

fn strip_inline_diff_fences(raw: &str) -> String {
    let mut out = Vec::new();
    let mut in_diff = false;
    for line in raw.lines() {
        let t = line.trim_start();
        if !in_diff && t.starts_with("```diff") {
            in_diff = true;
            continue;
        }
        if in_diff {
            if t.starts_with("```") {
                in_diff = false;
            }
            continue;
        }
        out.push(line);
    }
    out.join("\n")
}

/// Maximum rendered characters for the persisted `nextGoal` / `compressed.process`
/// handoff line. Long multi-part next steps must keep their tail instead of being
/// silently cut at the old 260-char limit.
pub const PROMPT_NEXT_GOAL_MAX_CHARS: usize = 4_000;

/// Extracts bullet items from an optional `## <heading>` section that was appended
/// into `compressed.result` (e.g. `关键约束` / `错误与纠偏`).
pub fn extract_result_section_items(result: &str, heading: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_section = false;
    for raw in result.lines() {
        let line = raw.trim();
        if let Some(h) = line.strip_prefix("## ") {
            in_section = h.trim() == heading;
            continue;
        }
        if !in_section {
            continue;
        }
        let Some(item) = line.strip_prefix("- ") else {
            continue;
        };
        let item = item.trim();
        if !item.is_empty() {
            out.push(item.to_string());
        }
    }
    out
}

/// Renders the bounded, zero-diff, canonical-path-keyed `<current-checkpoint-handoff>` body
/// (`<= 4,800` chars) while preserving `<task-target-spec>` (Root Goal + Active Steering + Next Focus).
pub fn render_prompt_handoff_summary(
    active_spine: &[&CheckpointData],
    current: &CheckpointData,
) -> String {
    let (plain_detail_without_spec, target_spec_opt) = extract_embedded_task_target_spec(&current.detail);
    let has_target_spec = target_spec_opt.is_some();
    let budget = *appsdk_table_engine::ordered(PROMPT_HANDOFF_BUDGET_TABLE, |r| {
        r.has_target_spec == has_target_spec
    })
    .expect("PROMPT_HANDOFF_BUDGET_TABLE covers bool");

    let ws = build_path_keyed_file_working_set(
        active_spine,
        current,
        budget.max_written_files,
        budget.max_read_files,
        budget.max_code_queries,
    );

    let comp = current.compressed.as_ref();
    let is_legacy_plain = comp.is_none()
        && ws.total_written_files == 0
        && ws.total_read_files == 0
        && ws.total_code_queries == 0;
    if is_legacy_plain {
        let clean = strip_inline_diff_fences(&plain_detail_without_spec);
        let spec_chars = target_spec_opt
            .as_ref()
            .map(|s| s.chars().count() + 2)
            .unwrap_or(0);
        let body_cap = budget.max_total_chars.saturating_sub(spec_chars).max(400);
        let mut body = if clean.chars().count() <= body_cap {
            clean
        } else {
            let mut cut: String = clean.chars().take(body_cap.saturating_sub(1)).collect();
            cut.push('…');
            cut
        };
        if let Some(spec) = target_spec_opt {
            if !body.is_empty() {
                body.push_str("\n\n");
            }
            body.push_str(&spec);
        }
        return body;
    }

    let conclusion_raw = comp
        .and_then(|c| c.result.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| current.summary.trim());
    let conclusion = compact_single_line(&strip_inline_diff_fences(conclusion_raw), budget.max_conclusion_chars);

    let mut sections: Vec<String> = Vec::new();
    if !conclusion.is_empty() {
        sections.push(format!("### 当前阶段结论\n{conclusion}"));
    }

    // Keep nextGoal ahead of facts/file indexes so the bounded body truncation can never
    // silently discard the remaining mainline action.
    if let Some(goal) = comp
        .and_then(|c| c.process.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != STOP_PROCESS_PLACEHOLDER)
    {
        sections.push(format!(
            "### 下一步行动\n{}",
            compact_single_line(goal, PROMPT_NEXT_GOAL_MAX_CHARS)
        ));
    }

    if let Some(c) = comp {
        let result_body = c.result.as_deref().unwrap_or("");
        for (section_heading, rendered_heading) in
            [("关键约束", "当前关键约束"), ("错误与纠偏", "错误与纠偏")]
        {
            let items: Vec<String> = extract_result_section_items(result_body, section_heading)
                .into_iter()
                .take(8)
                .map(|item| format!("- {}", compact_single_line(&item, 200)))
                .collect();
            if !items.is_empty() {
                sections.push(format!("### {rendered_heading}\n{}", items.join("\n")));
            }
        }

        let active_facts: Vec<String> = c
            .key_facts
            .iter()
            .map(|f| f.trim())
            .filter(|f| !f.is_empty())
            .take(budget.max_active_facts)
            .map(|f| format!("- {}", compact_single_line(f, budget.max_fact_chars)))
            .collect();
        if !active_facts.is_empty() {
            sections.push(format!("### 当前有效核验事实\n{}", active_facts.join("\n")));
        }

        let active_artifacts: Vec<String> = c
            .artifacts
            .iter()
            .map(|a| a.trim())
            .filter(|a| !a.is_empty())
            .take(budget.max_artifacts)
            .map(|a| format!("- {}", compact_single_line(a, 140)))
            .collect();
        if !active_artifacts.is_empty() {
            sections.push(format!("### 当前有效产物\n{}", active_artifacts.join("\n")));
        }
    }

    if !ws.written_files.is_empty() {
        let mut lines: Vec<String> = ws
            .written_files
            .iter()
            .map(|wf| format!("- {} (+{}/-{})", wf.path, wf.added, wf.removed))
            .collect();
        if ws.total_written_files > ws.written_files.len() {
            lines.push(format!(
                "- ... (+{} older written files; inspect diffs via `checkpoint.op(action=\"read\", checkpointId=\"{}\", full=true)`)",
                ws.total_written_files - ws.written_files.len(),
                current.checkpoint_id
            ));
        }
        sections.push(format!("### 已写/已改文件索引（按路径去重，零内联 Diff）\n{}", lines.join("\n")));
    }

    if !ws.read_files.is_empty() || !ws.code_queries.is_empty() {
        let mut lines: Vec<String> = Vec::new();
        for rf in &ws.read_files {
            let range_str = format_merged_read_ranges(rf);
            let seq_prefix = rf
                .latest_seq_tag
                .as_deref()
                .map(|t| format!("{t} "))
                .unwrap_or_default();
            lines.push(format!("- {seq_prefix}{}{range_str}", rf.path));
        }
        if ws.total_read_files > ws.read_files.len() {
            lines.push(format!(
                "- ... (+{} older read files in journal trace)",
                ws.total_read_files - ws.read_files.len()
            ));
        }
        for cq in &ws.code_queries {
            lines.push(format!("- {cq}"));
        }
        sections.push(format!("### 已读文件与代码检索索引（按路径合并行号）\n{}", lines.join("\n")));
    }

    let spec_chars = target_spec_opt
        .as_ref()
        .map(|s| s.chars().count() + 2)
        .unwrap_or(0);
    let body_cap = budget.max_total_chars.saturating_sub(spec_chars).max(800);
    let mut body = sections.join("\n\n");
    if body.chars().count() > body_cap {
        let mut cut: String = body.chars().take(body_cap.saturating_sub(1)).collect();
        cut.push('…');
        body = cut;
    }
    if let Some(spec) = target_spec_opt {
        if !body.is_empty() {
            body.push_str("\n\n");
        }
        body.push_str(&spec);
    }
    body
}

#[derive(Debug, Clone, Default)]
pub struct RetainedSaveTail {
    pub retained_steps: usize,
    pub messages: Vec<ModelMessage>,
    pub goal_anchor_preserved: bool,
}

fn assistant_tool_calls_fully_paired(msg: &ModelMessage, tool_results: &[ModelMessage]) -> bool {
    if msg.tool_calls.is_empty() {
        return true;
    }
    msg.tool_calls.iter().all(|tc| {
        tool_results
            .iter()
            .any(|res| res.tool_call_id.as_deref() == Some(tc.call_id.as_str()))
    })
}

fn fold_older_retained_tool_output(content: &str) -> String {
    let total_chars = content.chars().count();
    if total_chars <= AGENT_SAVE_OLDER_STEP_TOOL_FOLD_THRESHOLD_CHARS {
        return content.to_string();
    }
    let head: String = content
        .chars()
        .take(AGENT_SAVE_OLDER_STEP_TOOL_FOLD_HEAD_CHARS)
        .collect();
    let tail_skip = total_chars.saturating_sub(AGENT_SAVE_OLDER_STEP_TOOL_FOLD_TAIL_CHARS);
    let tail: String = content.chars().skip(tail_skip).collect();
    let omitted = total_chars.saturating_sub(
        AGENT_SAVE_OLDER_STEP_TOOL_FOLD_HEAD_CHARS + AGENT_SAVE_OLDER_STEP_TOOL_FOLD_TAIL_CHARS,
    );
    format!(
        "{head}\n... [已折叠历史步骤输出 {omitted} 字符；如需原文请调 checkpoint.op(action=\"trace\", keyword=\"...\", full=true)] ...\n{tail}"
    )
}

/// Slices the recent completed conversation steps to retain across an active `checkpoint.save`
/// compaction while keeping tool-call pairing intact, folding oversized `MessageRole::Tool` outputs
/// in older retained steps (`4..=10` back from head while keeping the newest 3 steps verbatim),
/// and preserving the latest user goal anchor when it differs from `base_directive`.
/// Remove checkpoint control calls and their matching results as one unit.
/// Remove checkpoint control calls and their matching results as one unit.
/// A pure checkpoint-control step is dropped whole, even when the assistant spoke
/// explanatory text alongside the control call.
fn strip_retained_checkpoint_control(
    assistant: &mut ModelMessage,
    results: &mut Vec<ModelMessage>,
) -> bool {
    const CHECKPOINT_CONTROL_NAMES: &[&str] = &["checkpoint.op", "checkpoint__op", "turn.end", "turn__end"];
    let before = assistant.tool_calls.len();
    assistant.tool_calls.retain(|tc| {
        let control = CHECKPOINT_CONTROL_NAMES.contains(&tc.name.as_str());
        if control {
            results.retain(|res| res.tool_call_id.as_deref() != Some(tc.call_id.as_str()));
        }
        !control
    });
    before == 0 || !assistant.tool_calls.is_empty()
}

pub struct RetainedTailSliceSpec<'a> {
    pub messages: &'a [ModelMessage],
    pub frozen_len: usize,
    pub completed_end: usize,
    pub max_steps: usize,
    pub max_tail_tokens: usize,
    pub latest_user_goal: Option<&'a str>,
    pub base_directive: &'a str,
}

pub fn slice_agent_save_retained_tail(
    messages: &[ModelMessage],
    frozen_len: usize,
    completed_end: usize,
    max_steps: usize,
    max_tail_tokens: usize,
    latest_user_goal: Option<&str>,
    base_directive: &str,
) -> RetainedSaveTail {
    slice_agent_save_retained_tail_with_tunables(
        RetainedTailSliceSpec {
            messages,
            frozen_len,
            completed_end,
            max_steps,
            max_tail_tokens,
            latest_user_goal,
            base_directive,
        },
        &ha_types::ContextTunables::default(),
    )
}

pub fn slice_agent_save_retained_tail_with_tunables(
    spec: RetainedTailSliceSpec<'_>,
    tunables: &ha_types::ContextTunables,
) -> RetainedSaveTail {
    let RetainedTailSliceSpec {
        messages,
        frozen_len,
        completed_end,
        max_steps,
        max_tail_tokens,
        latest_user_goal,
        base_directive,
    } = spec;
    let start = frozen_len.min(messages.len());
    let end = completed_end.min(messages.len()).max(start);
    let live = &messages[start..end];

    let mut groups: Vec<Vec<ModelMessage>> = Vec::new();
    let mut i = 0;
    while i < live.len() {
        match live[i].role {
            MessageRole::Tool => {
                // Skip orphan tool messages with no preceding assistant call.
                i += 1;
            }
            MessageRole::User => {
                if is_strip_from_retained_tail_wrapper(&live[i].content) {
                    // Drop stacked synthetic runtime/checkpoint wrappers before grouping/counting
                    // `max_steps` so only genuine dialogue & tool turns occupy retained tail slots.
                    i += 1;
                    continue;
                }
                let mut group = vec![live[i].clone()];
                i += 1;
                if i < live.len() && live[i].role == MessageRole::Assistant {
                    let mut assistant = live[i].clone();
                    i += 1;
                    let mut tool_results = Vec::new();
                    while i < live.len() && live[i].role == MessageRole::Tool {
                        tool_results.push(live[i].clone());
                        i += 1;
                    }
                    if strip_retained_checkpoint_control(&mut assistant, &mut tool_results)
                        && assistant_tool_calls_fully_paired(&assistant, &tool_results)
                    {
                        group.push(assistant);
                        group.extend(tool_results);
                    }
                }
                groups.push(group);
            }
            MessageRole::Assistant => {
                let mut assistant = live[i].clone();
                i += 1;
                let mut tool_results = Vec::new();
                while i < live.len() && live[i].role == MessageRole::Tool {
                    tool_results.push(live[i].clone());
                    i += 1;
                }
                if strip_retained_checkpoint_control(&mut assistant, &mut tool_results)
                    && assistant_tool_calls_fully_paired(&assistant, &tool_results)
                {
                    let mut group = Vec::with_capacity(1 + tool_results.len());
                    group.push(assistant);
                    group.extend(tool_results);
                    groups.push(group);
                }
            }
            MessageRole::System => {
                i += 1;
            }
        }
    }

    let keep_from = groups.len().saturating_sub(max_steps);
    let mut kept_groups = groups.split_off(keep_from);

    let older_cutoff = kept_groups
        .len()
        .saturating_sub(tunables.agent_save_verbatim_recent_steps);
    for group in &mut kept_groups[..older_cutoff] {
        for msg in group.iter_mut() {
            if msg.role == MessageRole::Tool {
                msg.content = fold_older_retained_tool_output(&msg.content);
            }
        }
    }

    if max_tail_tokens > 0 {
        while kept_groups.len() > 1 {
            let flat: Vec<ModelMessage> = kept_groups.iter().flatten().cloned().collect();
            let est =
                crate::wasm_chips::budget::estimate_messages_tokens_wasm(0, &flat, None)
                    .unwrap_or(0);
            if est <= max_tail_tokens {
                break;
            }
            kept_groups.remove(0);
        }
    }

    let mut retained: Vec<ModelMessage> = kept_groups.into_iter().flatten().collect();

    let goal_anchor_preserved = match latest_user_goal.map(str::trim).filter(|s| !s.is_empty()) {
        None => !base_directive.trim().is_empty(),
        Some(goal) => {
            if goal == base_directive.trim() {
                true
            } else {
                let already_present = retained
                    .iter()
                    .any(|m| m.role == MessageRole::User && m.content.contains(goal));
                if !already_present {
                    let anchor_body = if base_directive.trim().is_empty() {
                        format!(
                            "当前项目/任务最新用户目标（清场后保留，以最新用户指令为准）：\n{goal}"
                        )
                    } else {
                        format!(
                            "原始总目标 (Root Goal): {}\n当前最新用户补充/转向: {goal}\n（处理完局部调整后必须回归并完成原始总目标）",
                            base_directive.trim()
                        )
                    };
                    retained.insert(
                        0,
                        ModelMessage {
                            role: MessageRole::User,
                            content: format!(
                                "{ACTIVE_GOAL_ANCHOR_TAG}\n{anchor_body}\n</active-goal-anchor>"
                            ),
                            images: Vec::new(),
                            tool_calls: Vec::new(),
                            tool_call_id: None,
                        },
                    );
                }
                true
            }
        }
    };

    let retained_steps = retained
        .iter()
        .filter(|m| m.role == MessageRole::Assistant)
        .count();

    RetainedSaveTail {
        retained_steps,
        messages: retained,
        goal_anchor_preserved,
    }
}

/// Slices the recent completed tool-paired execution steps to retain across a live-turn
/// atomic `checkpoint.save` compaction, excluding a trailing pure-`checkpoint.save` trigger
/// step (while preserving mixed batches so tool pairing stays intact).
pub fn slice_atomic_save_retained_tail(
    messages: &[ModelMessage],
    frozen_len: usize,
    completed_end: usize,
    max_steps: usize,
    max_tail_tokens: usize,
    latest_user_goal: Option<&str>,
    base_directive: &str,
) -> RetainedSaveTail {
    slice_atomic_save_retained_tail_with_tunables(
        RetainedTailSliceSpec {
            messages,
            frozen_len,
            completed_end,
            max_steps,
            max_tail_tokens,
            latest_user_goal,
            base_directive,
        },
        &ha_types::ContextTunables::default(),
    )
}

pub fn slice_atomic_save_retained_tail_with_tunables(
    spec: RetainedTailSliceSpec<'_>,
    tunables: &ha_types::ContextTunables,
) -> RetainedSaveTail {
    let RetainedTailSliceSpec {
        messages,
        frozen_len,
        completed_end,
        max_steps,
        max_tail_tokens,
        latest_user_goal,
        base_directive,
    } = spec;
    let start = frozen_len.min(messages.len());
    let mut end = completed_end.min(messages.len()).max(start);

    // Trim a trailing pure-`checkpoint.save` trigger batch so resumed live context holds
    // only substantive work steps and never replays the scheduling call/receipt itself.
    let mut tool_start = end;
    while tool_start > start && messages[tool_start - 1].role == MessageRole::Tool {
        tool_start -= 1;
    }
    if tool_start > start {
        let prev = &messages[tool_start - 1];
        if prev.role == MessageRole::Assistant
            && !prev.tool_calls.is_empty()
            && prev
                .tool_calls
                .iter()
                .all(crate::fsm::is_checkpoint_save_tool_call)
        {
            end = tool_start - 1;
        }
    }

    let capped_steps = max_steps.min(tunables.agent_save_keep_recent_steps);
    if capped_steps == 0 {
        return RetainedSaveTail::default();
    }

    slice_agent_save_retained_tail_with_tunables(
        RetainedTailSliceSpec {
            messages,
            frozen_len: start,
            completed_end: end,
            max_steps: capped_steps,
            max_tail_tokens,
            latest_user_goal,
            base_directive,
        },
        tunables,
    )
}

#[derive(Debug, Clone)]
pub struct CommitCheckpointInput {
    pub outcome: String,
    pub summary: String,
    /// Explicit ordinal for standalone journals without a task. A task's
    /// journal always supplies its own current ordinal, including zero.
    pub turn_count: u64,
    pub compressed: Option<CompressedCheckpoint>,
    pub recovery_state: Option<Value>,
}

/// Only a terminal result for this task's current turn can be reused. Edits
/// change content, never identity. Review/subagent evidence is not a result.
pub fn current_terminal_checkpoint<'a>(
    snap: &'a TaskSnapshot,
    outcome: &str,
) -> Option<&'a CheckpointData> {
    let terminal =
        crate::status_projection_op::classify_task_status(snap.status).terminal_outcome_str?;
    snap.checkpoint
        .as_ref()
        .filter(|c| c.turn_count == snap.turn_count && c.outcome == terminal && terminal == outcome)
}

fn derive_checkpoint_title(summary: &str, compressed: Option<&CompressedCheckpoint>) -> String {
    let raw = compressed
        .and_then(|c| c.purpose.as_deref())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(summary)
        .replace('\n', " ");
    let trimmed = raw.trim();
    if trimmed.chars().count() <= 50 {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(49).collect();
        s.push('…');
        s
    }
}

/// Upper bound (chars) for materialized inline Tier-3 `detail` text while preserving
/// the full `### 回查指引` footer and optional lossless `fullDetailPath` pointer.
pub const MAX_CHECKPOINT_DETAIL_CHARS: usize = 32_000;

const TRACE_FOOTER_MARKER: &str = "\n\n### 回查指引";
const DETAIL_TRUNCATION_NOTICE: &str =
    "\n...（详版正文已按展示预算截断；完整历史请用下方回查命令或 checkpoint.read(includeTrace=true) 精确检索）";

/// Bounds inline checkpoint detail text using `LOSSLESS_BLOB_SPILL_POLICY_TABLE` while
/// preserving the `### 回查指引` footer and pointing to the lossless overflow blob when present.
pub fn apply_lossless_detail_bound(
    rendered: &str,
    inline_limit_chars: usize,
    full_detail_blob_path: Option<&str>,
) -> String {
    if crate::fsm::evaluate_lossless_blob_spill_policy(
        rendered.chars().count(),
        inline_limit_chars,
    ) == crate::fsm::LosslessBlobSpillAction::InlineOnly
    {
        return rendered.to_string();
    }
    let notice = match full_detail_blob_path.filter(|p| !p.trim().is_empty()) {
        Some(path) => format!(
            "\n...（详版正文已按展示预算 {inline_limit_chars} 字截断；完整无损全文已落盘至 `{path}`，或用 checkpoint.read(includeTrace=true) 精确检索）"
        ),
        None => DETAIL_TRUNCATION_NOTICE.to_string(),
    };
    if let Some(pos) = rendered.find(TRACE_FOOTER_MARKER) {
        let body = &rendered[..pos];
        let footer = &rendered[pos..];
        let reserved = footer.chars().count().saturating_add(notice.chars().count());
        let body_budget = inline_limit_chars.saturating_sub(reserved);
        let prefix: String = body.chars().take(body_budget).collect();
        let trimmed = prefix
            .rfind('\n')
            .filter(|&nl| nl >= prefix.len().saturating_mul(3) / 4)
            .map(|nl| &prefix[..nl])
            .unwrap_or(prefix.as_str());
        return format!("{trimmed}{notice}{footer}");
    }
    let body_budget = inline_limit_chars.saturating_sub(notice.chars().count());
    let prefix: String = rendered.chars().take(body_budget).collect();
    format!("{prefix}{notice}")
}

fn cap_checkpoint_detail_preserving_footer(rendered: String) -> String {
    apply_lossless_detail_bound(&rendered, MAX_CHECKPOINT_DETAIL_CHARS, None)
}

pub fn derive_checkpoint_detail_uncapped(
    summary: &str,
    compressed: Option<&CompressedCheckpoint>,
    lookup_history: &[String],
    checkpoint_id: &str,
    journal_from_seq: Option<u64>,
    journal_to_seq: Option<u64>,
) -> String {
    derive_checkpoint_detail_uncapped_with_tunables(
        summary,
        compressed,
        lookup_history,
        checkpoint_id,
        journal_from_seq,
        journal_to_seq,
        &ha_types::ContextTunables::default(),
    )
}

pub fn derive_checkpoint_detail_uncapped_with_tunables(
    summary: &str,
    compressed: Option<&CompressedCheckpoint>,
    lookup_history: &[String],
    checkpoint_id: &str,
    journal_from_seq: Option<u64>,
    journal_to_seq: Option<u64>,
    tunables: &ha_types::ContextTunables,
) -> String {
    let base = compressed
        .and_then(|c| c.result.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| summary.trim());

    let facts: Vec<&str> = compressed
        .map(|c| {
            c.key_facts
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let artifacts: Vec<&str> = compressed
        .map(|c| {
            c.artifacts
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let file_changes: Vec<String> = compressed
        .map(|c| {
            c.file_changes
                .iter()
                .map(|fc| format!("{} (+{}/-{})", fc.path, fc.added, fc.removed))
                .collect()
        })
        .unwrap_or_default();
    let lookups: Vec<&str> = lookup_history
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let next_goal: Option<&str> = compressed
        .and_then(|c| c.process.as_deref())
        .map(str::trim)
        .filter(|s| {
            !s.is_empty() && *s != STOP_PROCESS_PLACEHOLDER && !base.contains(*s)
        });

    if facts.is_empty()
        && artifacts.is_empty()
        && file_changes.is_empty()
        && lookups.is_empty()
        && next_goal.is_none()
    {
        return base.to_string();
    }

    let mut sections: Vec<String> = Vec::new();
    if !base.is_empty() {
        if base.trim_start().starts_with("## ") {
            sections.push(base.to_string());
        } else {
            sections.push(format!("### 事实核定总结\n{base}"));
        }
    }
    if !artifacts.is_empty() || !file_changes.is_empty() {
        let mut lines = Vec::new();
        for a in &artifacts {
            lines.push(format!("- {a}"));
        }
        for fc in &file_changes {
            lines.push(format!("- {fc}"));
        }
        sections.push(format!("### 重要成果与产物\n{}", lines.join("\n")));
    }
    if !lookups.is_empty() {
        let body = lookups
            .iter()
            .map(|l| format!("- {l}"))
            .collect::<Vec<_>>()
            .join("\n");
        sections.push(format!("### 文件与代码查询历史\n{body}"));
    }
    if !facts.is_empty() {
        let body = facts
            .iter()
            .map(|f| format!("- {f}"))
            .collect::<Vec<_>>()
            .join("\n");
        sections.push(format!("### 已核验事实与实测证据\n{body}"));
    }
    if let Some(comp) = compressed {
        let diff_records: Vec<&ha_types::FileChangeRecord> = comp
            .file_changes
            .iter()
            .filter(|fc| fc.diff.as_deref().is_some_and(|d| !d.trim().is_empty()))
            .collect();
        if !diff_records.is_empty() {
            let mut diff_blocks: Vec<String> = Vec::new();
            let mut used_lines: usize = 0;
            for fc in diff_records {
                let raw_diff = fc.diff.as_deref().unwrap_or("").trim_end();
                let all_lines: Vec<&str> = raw_diff.lines().collect();
                let total_lines = all_lines.len();
                let remaining = MAX_DETAIL_DIFF_TOTAL_LINES.saturating_sub(used_lines);
                if remaining == 0 {
                    diff_blocks.push(format!(
                        "- {} (+{}/-{})（共 {total_lines} 行，已达 diff 摘要行数上限，完整 diff 见 `checkpoint.op(action=\"read\", checkpointId=\"{checkpoint_id}\", full=true)`）",
                        fc.path, fc.added, fc.removed
                    ));
                    continue;
                }
                let take = total_lines.min(MAX_DETAIL_DIFF_LINES_PER_FILE).min(remaining);
                used_lines = used_lines.saturating_add(take);
                let snippet = all_lines[..take].join("\n");
                let truncation_note = if take < total_lines {
                    format!(
                        "\n...（共 {total_lines} 行，完整 diff 见 `checkpoint.op(action=\"read\", checkpointId=\"{checkpoint_id}\", full=true)`）"
                    )
                } else {
                    String::new()
                };
                diff_blocks.push(format!(
                    "- {} (+{}/-{})\n```diff\n{snippet}\n```{truncation_note}",
                    fc.path, fc.added, fc.removed
                ));
            }
            sections.push(format!("### 文件变更与 Diff\n{}", diff_blocks.join("\n\n")));
        }
    }
    if let Some(goal) = next_goal {
        let rendered_goal = if goal.chars().count() > tunables.prompt_next_goal_max_chars {
            compact_single_line(goal, tunables.prompt_next_goal_max_chars)
        } else {
            goal.to_string()
        };
        sections.push(format!("### 下一步行动\n{rendered_goal}"));
    }

    let seq_range_line = match (journal_from_seq, journal_to_seq) {
        (Some(f), Some(t)) => format!("- 流水范围：`seq={f}..{t}`\n"),
        _ => String::new(),
    };
    sections.push(format!(
        "### 回查指引（查原记录优先于重复搜索）\n\
         {seq_range_line}\
         - 完整详情：`checkpoint.read(checkpointId=\"{checkpoint_id}\", full=true)`\n\
         - 按关键词检索流水：`checkpoint.read(checkpointId=\"{checkpoint_id}\", includeTrace=true, keyword=\"<关键词>\")`\n\
         - 按 seq 精确回读：`checkpoint.read(seq=<seq>, full=true)`\n\
         - 查兄弟或前任任务流水：`checkpoint.search(taskId=\"task-...\", query=\"<关键词>\")`（禁止用 shell/python 手翻 `~/.humanagent/tasks/`）\n\
         - 下一轮如需核对已查文件、行号、命令或报错原文，先看上方查询历史与已核验事实并按 `seq` / `keyword` 回查流水，避免重复通读或盲目重搜。"
    ));
    sections.join("\n\n")
}

pub fn derive_checkpoint_detail(
    summary: &str,
    compressed: Option<&CompressedCheckpoint>,
    lookup_history: &[String],
    checkpoint_id: &str,
    journal_from_seq: Option<u64>,
    journal_to_seq: Option<u64>,
) -> String {
    cap_checkpoint_detail_preserving_footer(derive_checkpoint_detail_uncapped(
        summary,
        compressed,
        lookup_history,
        checkpoint_id,
        journal_from_seq,
        journal_to_seq,
    ))
}

pub fn commit_checkpoint(
    store: &dyn JournalSink,
    task_id: &str,
    input: CommitCheckpointInput,
) -> Result<CheckpointData, KernelError> {
    commit_checkpoint_with_task_status(store, task_id, input, None)
}

/// Persist the turn result and an explicit nonterminal Task lifecycle effect in
/// the same event, so a crash cannot expose an intermediate successful Task.
pub fn commit_checkpoint_with_task_status(
    store: &dyn JournalSink,
    task_id: &str,
    input: CommitCheckpointInput,
    task_status: Option<ha_types::TaskStatus>,
) -> Result<CheckpointData, KernelError> {
    prepare_checkpoint(input).commit(store, task_id, task_status)
}

/// Persist a checkpoint together with fault-tolerant closeout metadata (`learned`,
/// `note`, and `closeoutChecklist`) on the authoritative `CheckpointData` record.
pub fn commit_checkpoint_with_closeout(
    store: &dyn JournalSink,
    task_id: &str,
    input: CommitCheckpointInput,
    closeout: ha_types::CloseoutMetadata,
) -> Result<CheckpointData, KernelError> {
    commit_checkpoint_with_task_status_and_closeout(store, task_id, input, None, closeout)
}

/// Persist the turn result, optional nonterminal Task lifecycle effect, and
/// fault-tolerant closeout metadata in a single atomic checkpoint event.
pub fn commit_checkpoint_with_task_status_and_closeout(
    store: &dyn JournalSink,
    task_id: &str,
    input: CommitCheckpointInput,
    task_status: Option<ha_types::TaskStatus>,
    closeout: ha_types::CloseoutMetadata,
) -> Result<CheckpointData, KernelError> {
    commit_checkpoint_with_task_status_closeout_and_tags(
        store,
        task_id,
        input,
        task_status,
        closeout,
        Vec::new(),
    )
}

pub fn commit_checkpoint_with_task_status_closeout_and_tags(
    store: &dyn JournalSink,
    task_id: &str,
    input: CommitCheckpointInput,
    task_status: Option<ha_types::TaskStatus>,
    closeout: ha_types::CloseoutMetadata,
    tags: Vec<String>,
) -> Result<CheckpointData, KernelError> {
    let mut prepared = prepare_checkpoint(input);
    prepared.set_closeout_metadata(closeout);
    if !tags.is_empty() {
        prepared.set_tags(tags);
    }
    prepared.commit(store, task_id, task_status)
}

/// Render the same ID, title and result that will be published, without writing
/// a provisional checkpoint or allocating a new identity at commit time.
pub struct PreparedCheckpoint(CheckpointData, Option<String>);

pub fn prepare_checkpoint(input: CommitCheckpointInput) -> PreparedCheckpoint {
    let checkpoint_id = format!("ckpt-{}", Uuid::new_v4());
    let detail = derive_checkpoint_detail(
        &input.summary,
        input.compressed.as_ref(),
        &[],
        &checkpoint_id,
        None,
        None,
    );
    PreparedCheckpoint(
        CheckpointData {
            checkpoint_id,
            title: derive_checkpoint_title(&input.summary, input.compressed.as_ref()),
            detail,
            outcome: input.outcome,
            summary: input.summary,
            created_at: chrono::Utc::now().to_rfc3339(),
            turn_count: input.turn_count,
            compressed: input.compressed,
            recovery_state: input.recovery_state,
            policy_version: Some(ha_types::CURRENT_POLICY_VERSION.to_string()),
            tool_schema_version: Some(ha_types::CURRENT_TOOL_SCHEMA_VERSION.to_string()),
            ..Default::default()
        },
        None,
    )
}

impl PreparedCheckpoint {
    pub fn data(&self) -> &CheckpointData { &self.0 }

    fn refresh_detail(&mut self) {
        let mut detail = derive_checkpoint_detail(
            &self.0.summary,
            self.0.compressed.as_ref(),
            &self.0.lookup_history,
            &self.0.checkpoint_id,
            self.0.journal_from_seq,
            self.0.journal_to_seq,
        );
        if let Some(ref spec) = self.1 {
            if !spec.trim().is_empty() && !detail.contains("<task-target-spec") {
                if !detail.is_empty() {
                    detail.push_str("\n\n");
                }
                detail.push_str(spec);
            }
        }
        self.0.detail = detail;
    }

    pub fn set_task_target_spec(&mut self, spec: Option<String>) {
        self.1 = spec;
        self.refresh_detail();
    }

    pub fn attach_task_target_spec_from_snapshot(
        &mut self,
        snap: &TaskSnapshot,
        entries: &[ha_types::JournalEntry],
    ) {
        let owner = crate::fsm::effective_runtime_slot(snap);
        let is_shared_main = crate::fsm::lookup_role_policy_for_key(
            owner,
            snap.policy_subagent_role(),
            snap.is_design_member(),
        )
        .is_control_plane_slot
            && snap.parent_task_id.is_none();
        let (last_close_seq, active_patches) = if is_shared_main {
            let (lcs, patches, _) =
                crate::fsm::shared_main_projection_op::extract_active_goal_patches_after_last_close(
                    &snap.goal_patches,
                    entries,
                );
            (lcs, patches)
        } else {
            (None, snap.goal_patches.clone())
        };
        let active_root_goal = crate::goal_patch_op::resolve_active_round_root_goal(
            &snap.directive,
            entries,
            last_close_seq,
        );
        let spec = crate::goal_patch_op::format_checkpoint_tail_task_target_spec(
            &active_root_goal,
            &active_patches,
            &snap.plan_steps,
            self.0.compressed.as_ref().and_then(|c| c.process.as_deref()),
            Some(&self.0.checkpoint_id),
            false,
        );
        self.set_task_target_spec(spec);
    }

    pub fn set_recovery_state(&mut self, state: Value) {
        self.0.recovery_state = Some(state);
    }

    pub fn set_title(&mut self, title: String) {
        self.0.title = title;
    }

    /// Sets an explicit Tier 2 folded summary without disturbing Tier 3 detail or `compressed.result`.
    pub fn set_summary(&mut self, summary: String) {
        let trimmed = summary.trim().to_string();
        if !trimmed.is_empty() {
            self.0.summary = trimmed.clone();
            if let Some(ref mut comp) = self.0.compressed {
                comp.summary = trimmed;
            }
        }
    }

    /// Sets an explicit Tier 3 full original detail text while keeping `summary` intact.
    pub fn set_detail(&mut self, detail: String) {
        let trimmed = detail.trim().to_string();
        if !trimmed.is_empty() {
            self.0.detail = trimmed;
        }
    }

    pub fn set_lookup_history(&mut self, lookup_history: Vec<String>) {
        self.0.lookup_history = lookup_history;
        self.refresh_detail();
    }

    pub fn set_tags(&mut self, tags: Vec<String>) {
        self.0.tags = enrich_checkpoint_tags(&tags, None, None);
    }

    pub fn set_closeout_metadata(&mut self, meta: ha_types::CloseoutMetadata) {
        self.0.learned = meta.learned.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        self.0.note = meta.note.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        self.0.closeout_checklist = meta.closeout_checklist;
    }

    pub fn set_compaction_status(&mut self, status: ha_types::CheckpointCompactionStatus) {
        self.0.compaction_status = status;
    }

    pub fn set_tree_metadata(
        &mut self,
        parent_checkpoint_id: Option<String>,
        kind: ha_types::CheckpointKind,
        journal_from_seq: Option<u64>,
        journal_to_seq: Option<u64>,
        workspace_fingerprint: Option<ha_types::WorkspaceFingerprint>,
    ) {
        self.0.parent_checkpoint_id = parent_checkpoint_id;
        self.0.kind = kind;
        self.0.journal_from_seq = journal_from_seq;
        self.0.journal_to_seq = journal_to_seq;
        self.0.workspace_fingerprint = workspace_fingerprint;
        self.refresh_detail();
    }

    pub fn commit(
        self, store: &dyn JournalSink, task_id: &str, task_status: Option<ha_types::TaskStatus>,
    ) -> Result<CheckpointData, KernelError> {
        commit_with_outcomes(
            store,
            task_id,
            self.0,
            crate::status_projection_op::TASK_OUTCOME_CLASSIFICATION_TABLE,
            task_status,
        )
    }
}

fn derive_fallback_key_fact_with_max(
    summary: &str,
    compressed: Option<&CompressedCheckpoint>,
    max_chars: usize,
) -> Option<String> {
    let raw = compressed
        .and_then(|c| c.result.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != STOP_PROCESS_PLACEHOLDER)
        .or_else(|| {
            let s = summary.trim();
            (!s.is_empty() && s != STOP_PROCESS_PLACEHOLDER).then_some(s)
        })?;
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() || normalized == STOP_PROCESS_PLACEHOLDER {
        return None;
    }
    if normalized.chars().count() > max_chars {
        let mut s: String = normalized.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        Some(s)
    } else {
        Some(normalized)
    }
}

/// Carry forward `lookup_history`, `key_facts`, `artifacts`, and `file_changes`
/// (with unified diffs) from the active checkpoint spine, extract current-span
/// lookup history from `entries`, and populate lineage metadata before commit.
pub fn enrich_checkpoint_from_spine_and_journal(
    prepared: &mut PreparedCheckpoint,
    snap: &TaskSnapshot,
    entries: &[ha_types::JournalEntry],
    kind: ha_types::CheckpointKind,
    workspace_fingerprint: Option<ha_types::WorkspaceFingerprint>,
) {
    enrich_checkpoint_from_spine_and_journal_with_tunables(
        prepared,
        snap,
        entries,
        kind,
        workspace_fingerprint,
        &ha_types::ContextTunables::default(),
    );
}

pub fn enrich_checkpoint_from_spine_and_journal_with_tunables(
    prepared: &mut PreparedCheckpoint,
    snap: &TaskSnapshot,
    entries: &[ha_types::JournalEntry],
    kind: ha_types::CheckpointKind,
    workspace_fingerprint: Option<ha_types::WorkspaceFingerprint>,
    tunables: &ha_types::ContextTunables,
) {
    enrich_checkpoint_with_subtree_evidence_with_tunables(
        prepared,
        snap,
        entries,
        kind,
        workspace_fingerprint,
        SubtreeCheckpointEvidence {
            extra_file_changes: &[],
            extra_changed_paths: &[],
            extra_lookups: &[],
        },
        tunables,
    );
}

/// Same as [`enrich_checkpoint_from_spine_and_journal`] while also folding delegated child
/// tasks' `file_changes`, `changed_files` paths, and `task=<child_id>`-tagged `lookup_history`
/// BEFORE the checkpoint is committed. For `TurnTerminal` checkpoints, seeds the terminal
/// delivery summary as leading `key_facts[0]` so stale in-progress spine facts never hide it.
#[allow(clippy::too_many_arguments)]
pub fn enrich_checkpoint_with_subtree_evidence(
    prepared: &mut PreparedCheckpoint,
    snap: &TaskSnapshot,
    entries: &[ha_types::JournalEntry],
    kind: ha_types::CheckpointKind,
    workspace_fingerprint: Option<ha_types::WorkspaceFingerprint>,
    extra_file_changes: &[ha_types::FileChangeRecord],
    extra_changed_paths: &[String],
    extra_lookups: &[String],
) {
    enrich_checkpoint_with_subtree_evidence_with_tunables(
        prepared,
        snap,
        entries,
        kind,
        workspace_fingerprint,
        SubtreeCheckpointEvidence {
            extra_file_changes,
            extra_changed_paths,
            extra_lookups,
        },
        &ha_types::ContextTunables::default(),
    );
}

pub fn enrich_checkpoint_with_subtree_evidence_with_tunables(
    prepared: &mut PreparedCheckpoint,
    snap: &TaskSnapshot,
    entries: &[ha_types::JournalEntry],
    kind: ha_types::CheckpointKind,
    workspace_fingerprint: Option<ha_types::WorkspaceFingerprint>,
    subtree: SubtreeCheckpointEvidence<'_>,
    tunables: &ha_types::ContextTunables,
) {
    enrich_checkpoint_inner(
        prepared,
        snap,
        entries,
        EnrichCheckpointOptions {
            kind,
            workspace_fingerprint,
            subtree,
            replace_spine_semantics: false,
            tunables,
        },
    );
}

/// Enriches a semantically compacted checkpoint WITHOUT pulling superseded pre-compaction
/// prose `key_facts` or stale `artifacts` back from ancestor checkpoints.
pub fn enrich_semantically_compacted_checkpoint(
    prepared: &mut PreparedCheckpoint,
    snap: &TaskSnapshot,
    entries: &[ha_types::JournalEntry],
    kind: ha_types::CheckpointKind,
    workspace_fingerprint: Option<ha_types::WorkspaceFingerprint>,
) {
    enrich_semantically_compacted_checkpoint_with_tunables(
        prepared,
        snap,
        entries,
        kind,
        workspace_fingerprint,
        &ha_types::ContextTunables::default(),
    );
}

pub fn enrich_semantically_compacted_checkpoint_with_tunables(
    prepared: &mut PreparedCheckpoint,
    snap: &TaskSnapshot,
    entries: &[ha_types::JournalEntry],
    kind: ha_types::CheckpointKind,
    workspace_fingerprint: Option<ha_types::WorkspaceFingerprint>,
    tunables: &ha_types::ContextTunables,
) {
    enrich_checkpoint_inner(
        prepared,
        snap,
        entries,
        EnrichCheckpointOptions {
            kind,
            workspace_fingerprint,
            subtree: SubtreeCheckpointEvidence {
                extra_file_changes: &[],
                extra_changed_paths: &[],
                extra_lookups: &[],
            },
            replace_spine_semantics: true,
            tunables,
        },
    );
    prepared.set_compaction_status(ha_types::CheckpointCompactionStatus::Compacted);
}

pub struct SubtreeCheckpointEvidence<'a> {
    pub extra_file_changes: &'a [ha_types::FileChangeRecord],
    pub extra_changed_paths: &'a [String],
    pub extra_lookups: &'a [String],
}

struct EnrichCheckpointOptions<'a> {
    kind: ha_types::CheckpointKind,
    workspace_fingerprint: Option<ha_types::WorkspaceFingerprint>,
    subtree: SubtreeCheckpointEvidence<'a>,
    replace_spine_semantics: bool,
    tunables: &'a ha_types::ContextTunables,
}

fn enrich_checkpoint_inner(
    prepared: &mut PreparedCheckpoint,
    snap: &TaskSnapshot,
    entries: &[ha_types::JournalEntry],
    opts: EnrichCheckpointOptions<'_>,
) {
    let EnrichCheckpointOptions {
        kind,
        workspace_fingerprint,
        subtree,
        replace_spine_semantics,
        tunables,
    } = opts;
    let extra_file_changes = subtree.extra_file_changes;
    let extra_changed_paths = subtree.extra_changed_paths;
    let extra_lookups = subtree.extra_lookups;
    let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(
        &snap.checkpoints,
        snap.active_checkpoint_id.as_deref(),
    );
    let prev_seq = lineage
        .active_spine
        .last()
        .and_then(|c| c.journal_to_seq)
        .unwrap_or(0)
        .max(
            entries
                .iter()
                .filter(|e| e.kind == "checkpoint" || e.kind == "checkpoint.branched")
                .map(|e| e.seq)
                .max()
                .unwrap_or(0),
        );
    let max_seq = entries.last().map(|e| e.seq).unwrap_or(0);
    let (span_lookups, from_seq, to_seq) = if max_seq > 0 {
        let f = prev_seq.saturating_add(1).min(max_seq);
        let t = max_seq.max(f);
        (
            extract_lookup_history_from_journal_with_tunables(entries, f, t, tunables),
            Some(f),
            Some(t),
        )
    } else {
        (Vec::new(), None, None)
    };
    let mut combined_new_lookups = Vec::with_capacity(extra_lookups.len() + span_lookups.len());
    combined_new_lookups.extend(extra_lookups.iter().cloned());
    combined_new_lookups.extend(span_lookups);
    let merged_lookups = merge_checkpoint_lookup_history_from_spine_with_tunables(
        &lineage.active_spine,
        &combined_new_lookups,
        tunables,
    );
    let (mut cur_facts, cur_artifacts, mut cur_changes) = match prepared.0.compressed.as_ref() {
        Some(comp) => (
            comp.key_facts.clone(),
            comp.artifacts.clone(),
            comp.file_changes.clone(),
        ),
        None => (Vec::new(), Vec::new(), Vec::new()),
    };
    let had_explicit_facts = replace_spine_semantics
        || cur_facts.iter().any(|f| !f.trim().is_empty());
    let had_explicit_artifacts = replace_spine_semantics
        || cur_artifacts.iter().any(|a| !a.trim().is_empty());
    if kind == ha_types::CheckpointKind::TurnTerminal && !had_explicit_facts {
        if let Some(seed) = derive_fallback_key_fact_with_max(
            &prepared.0.summary,
            prepared.0.compressed.as_ref(),
            tunables.fallback_key_fact_max_chars,
        ) {
            cur_facts.push(seed);
        }
    }
    let (mut merged_facts, merged_artifacts) =
        synthesize_checkpoint_state_facts_and_artifacts_with_tunables(
            &lineage.active_spine,
            &cur_facts,
            had_explicit_facts,
            &cur_artifacts,
            had_explicit_artifacts,
            tunables,
        );
    if merged_facts.is_empty() {
        if let Some(seed) = derive_fallback_key_fact_with_max(
            &prepared.0.summary,
            prepared.0.compressed.as_ref(),
            tunables.fallback_key_fact_max_chars,
        ) {
            merged_facts.push(seed);
        }
    }
    cur_changes.extend(extra_file_changes.iter().cloned());
    let merged_changes = merge_changed_file_paths_into_records(
        merge_checkpoint_file_changes_from_spine(&lineage.active_spine, &cur_changes),
        extra_changed_paths,
    );
    match prepared.0.compressed.as_mut() {
        Some(comp) => {
            comp.key_facts = merged_facts;
            comp.artifacts = merged_artifacts;
            comp.file_changes = merged_changes;
        }
        None if !merged_facts.is_empty()
            || !merged_artifacts.is_empty()
            || !merged_changes.is_empty() =>
        {
            prepared.0.compressed = Some(CompressedCheckpoint {
                summary: prepared.0.summary.clone(),
                purpose: Some(snap.title.clone()),
                process: None,
                result: Some(prepared.0.summary.clone()),
                key_facts: merged_facts,
                artifacts: merged_artifacts,
                file_changes: merged_changes,
            });
        }
        None => {}
    }
    prepared.set_tree_metadata(
        snap.active_checkpoint_id.clone(),
        kind,
        from_seq,
        to_seq,
        workspace_fingerprint,
    );
    prepared.set_lookup_history(merged_lookups);
    prepared.attach_task_target_spec_from_snapshot(snap, entries);
}

fn commit_with_outcomes(
    store: &dyn JournalSink,
    task_id: &str,
    input: CheckpointData,
    outcomes: &[(&'static str, bool)],
    task_status: Option<ha_types::TaskStatus>,
) -> Result<CheckpointData, KernelError> {
    if input.summary.trim().is_empty() {
        return Err(KernelError::Invalid(
            "checkpoint requires a nonempty summary".into(),
        ));
    }
    let snapshot = store.rebuild_task_snapshot(task_id);
    let turn_count = snapshot.as_ref().map_or(input.turn_count, |s| s.turn_count);
    if let Some(snap) = snapshot.as_ref() {
        use crate::status_projection_op::classify_task_status;
        #[derive(Clone, Copy)]
        enum Action { Reuse, Edit, Reject, Append }
        struct Facts {
            append_lifecycle: bool,
            closed: bool,
            terminal: Option<&'static str>,
            existing: bool,
            same_summary: bool,
            task_outcome: bool,
        }
        type CommitGuard = fn(&Facts, &str) -> bool;
        let existing = current_terminal_checkpoint(snap, &input.outcome);
        // A new pending boundary must survive summary dedup, as must its promotion.
        use ha_types::CheckpointCompactionStatus::{Compacted, Pending};
        let append_lifecycle = existing.is_some_and(|c| {
            input.compaction_status == Pending
                || (input.compaction_status == Compacted && c.compaction_status != Compacted)
        });
        let has_new_tags_to_merge = !input.tags.is_empty()
            && existing.is_some_and(|ex| {
                input
                    .tags
                    .iter()
                    .filter_map(|t| normalize_checkpoint_tag(t))
                    .any(|nt| !ex.tags.iter().any(|et| et.eq_ignore_ascii_case(&nt)))
            });
        const COMMIT: &[(CommitGuard, Action)] = &[
            (|f, _| f.append_lifecycle, Action::Append),
            (|f, _| f.existing && f.closed, Action::Reuse),
            (|f, _| f.existing && f.same_summary, Action::Reuse),
            (|f, _| f.existing, Action::Edit),
            (|f, outcome| (f.closed || f.terminal.is_some()) && f.task_outcome
                && f.terminal != Some(outcome), Action::Reject),
            (|_, _| true, Action::Append),
        ];
        let facts = Facts {
            append_lifecycle,
            closed: snap.stage == Some(TaskStage::Closed),
            terminal: classify_task_status(snap.status).terminal_outcome_str,
            existing: existing.is_some(),
            same_summary: existing.is_some_and(|c| c.summary == input.summary),
            task_outcome: appsdk_table_engine::find_rule(outcomes, |r| r.0 == input.outcome)
                .map_err(|code| KernelError::Invalid(code.into()))?.is_some(),
        };
        let mut chosen_action = appsdk_table_engine::decide(&(COMMIT).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let (guard, _) = *__r; guard(&facts, &input.outcome) }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next()).expect("commit policy").1;
        if matches!(chosen_action, Action::Reuse) && !facts.closed && has_new_tags_to_merge {
            chosen_action = Action::Edit;
        }
        match chosen_action {
            Action::Reuse => return Ok(existing.expect("reused checkpoint").clone()),
            Action::Edit => {
                // Refine the handoff summary without replacing recovery state or evidence.
                let id = &existing.expect("edited checkpoint").checkpoint_id;
                let unique = |s: &TaskSnapshot| {
                    appsdk_table_engine::find_rule(&s.checkpoints, |c| &c.checkpoint_id == id)
                        .map_err(|code| KernelError::Invalid(code.into()))?
                        .cloned()
                        .ok_or_else(|| KernelError::Invalid(format!("missing checkpoint {id} for {task_id}")))
                };
                unique(snap)?;
                let mut edit = BTreeMap::from([
                    ("checkpointId".into(), Value::String(id.clone())),
                    ("summary".into(), Value::String(input.summary)),
                ]);
                if !input.tags.is_empty() {
                    let prev_tags = existing.map(|c| c.tags.as_slice()).unwrap_or(&[]);
                    let mut combined: Vec<String> = prev_tags.to_vec();
                    combined.extend(input.tags.iter().cloned());
                    if let Some(st_tag) = outcome_status_auto_tag(&input.outcome) {
                        combined.push(st_tag.to_string());
                    }
                    let merged_tags = enrich_checkpoint_tags(&combined, None, Some(snap));
                    edit.insert("tags".into(), serde_json::to_value(merged_tags)?);
                }
                store.append(&store.journal_path(task_id), "checkpoint.edited", edit)?;
                let updated = store.rebuild_task_snapshot(task_id)
                    .ok_or_else(|| KernelError::UnknownTask(task_id.into()))?;
                return unique(&updated);
            }
            Action::Reject => return Err(KernelError::Invalid(format!(
                "checkpoint {} conflicts with task {task_id} status {:?}", input.outcome, snap.status
            ))),
            Action::Append => {}
        }
    }
    let mut raw_with_status = input.tags.clone();
    if let Some(st_tag) = outcome_status_auto_tag(&input.outcome) {
        raw_with_status.push(st_tag.to_string());
    }
    let enriched_tags = enrich_checkpoint_tags(&raw_with_status, None, snapshot.as_ref());
    let ckpt = CheckpointData {
        turn_count,
        tags: enriched_tags,
        policy_version: Some(
            input
                .policy_version
                .unwrap_or_else(|| ha_types::CURRENT_POLICY_VERSION.to_string()),
        ),
        tool_schema_version: Some(
            input
                .tool_schema_version
                .unwrap_or_else(|| ha_types::CURRENT_TOOL_SCHEMA_VERSION.to_string()),
        ),
        ..input
    };
    let Value::Object(map) = serde_json::to_value(&ckpt)? else {
        return Err(KernelError::Invalid(
            "failed to serialize checkpoint".into(),
        ));
    };
    let mut btree: BTreeMap<String, Value> = map.into_iter().collect();
    if let Some(status) = task_status {
        btree.insert("taskStatus".into(), serde_json::to_value(status)?);
    }
    // Delivery source policy version travels with the checkpoint that produced the bytes,
    // so replay never has to guess which verification rule applied.
    btree.insert(
        ha_types::DeliveryPolicyVersion::KEY.into(),
        serde_json::to_value(ha_types::DeliveryPolicyVersion::CURRENT)?,
    );
    store.append(&store.journal_path(task_id), "checkpoint", btree)?;
    Ok(ckpt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct MemoryJournalSink {
        entries: Mutex<Vec<(String, BTreeMap<String, Value>)>>,
    }

    impl MemoryJournalSink {
        fn new() -> Self {
            Self {
                entries: Mutex::new(Vec::new()),
            }
        }
    }

    impl JournalSink for MemoryJournalSink {
        fn journal_path(&self, task_id: &str) -> std::path::PathBuf {
            std::path::PathBuf::from(format!("{task_id}.jsonl"))
        }

        fn append(
            &self,
            _path: &std::path::Path,
            kind: &str,
            data: BTreeMap<String, Value>,
        ) -> Result<ha_types::JournalEntry, KernelError> {
            let mut guard = self.entries.lock().expect("lock");
            let seq = (guard.len() + 1) as u64;
            guard.push((kind.to_string(), data.clone()));
            Ok(ha_types::JournalEntry {
                seq,
                ts: "2026-12-25T00:00:00Z".to_string(),
                kind: kind.to_string(),
                data,
            })
        }

        fn rebuild_task_snapshot(&self, _task_id: &str) -> Option<TaskSnapshot> {
            None
        }

        fn cas_task_transition_box(
            &self,
            _task_id: &str,
            _expected_epoch: u64,
            _kind: &str,
            _build_data: ha_types::TaskSnapshotBuilder<'_>,
        ) -> Result<(ha_types::JournalEntry, TaskSnapshot), KernelError> {
            Err(KernelError::Invalid("unsupported in unit test".into()))
        }
    }

    #[test]
    fn newly_committed_checkpoint_persists_policy_and_tool_schema_versions() {
        let sink = MemoryJournalSink::new();
        let ckpt = commit_checkpoint(
            &sink,
            "task-version-test",
            CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "Verified version pinning on commit".into(),
                turn_count: 1,
                compressed: None,
                recovery_state: None,
            },
        )
        .expect("commit_checkpoint must succeed");

        assert_eq!(
            ckpt.policy_version.as_deref(),
            Some(ha_types::CURRENT_POLICY_VERSION)
        );
        assert_eq!(
            ckpt.tool_schema_version.as_deref(),
            Some(ha_types::CURRENT_TOOL_SCHEMA_VERSION)
        );

        let guard = sink.entries.lock().expect("lock");
        assert_eq!(guard.len(), 1);
        assert_eq!(guard[0].0, "checkpoint");
        assert_eq!(
            guard[0].1.get("policyVersion").and_then(Value::as_str),
            Some(ha_types::CURRENT_POLICY_VERSION)
        );
        assert_eq!(
            guard[0].1.get("toolSchemaVersion").and_then(Value::as_str),
            Some(ha_types::CURRENT_TOOL_SCHEMA_VERSION)
        );
    }

    #[test]
    fn commit_populates_versions_even_when_direct_checkpoint_data_omits_them() {
        let sink = MemoryJournalSink::new();
        let direct = CheckpointData {
            checkpoint_id: "ckpt-direct".into(),
            outcome: "continued".into(),
            summary: "Direct checkpoint commit".into(),
            turn_count: 2,
            ..Default::default()
        };
        let committed = commit_with_outcomes(
            &sink,
            "task-direct",
            direct,
            crate::status_projection_op::TASK_OUTCOME_CLASSIFICATION_TABLE,
            None,
        )
        .expect("commit_with_outcomes must populate missing versions");

        assert_eq!(
            committed.policy_version.as_deref(),
            Some(ha_types::CURRENT_POLICY_VERSION)
        );
        assert_eq!(
            committed.tool_schema_version.as_deref(),
            Some(ha_types::CURRENT_TOOL_SCHEMA_VERSION)
        );
        let guard = sink.entries.lock().expect("lock");
        assert_eq!(
            guard[0].1.get("policyVersion").and_then(Value::as_str),
            Some(ha_types::CURRENT_POLICY_VERSION)
        );
        assert_eq!(
            guard[0].1.get("toolSchemaVersion").and_then(Value::as_str),
            Some(ha_types::CURRENT_TOOL_SCHEMA_VERSION)
        );
    }

    #[test]
    fn derive_checkpoint_detail_preserves_legacy_simple_checkpoint() {
        let out = derive_checkpoint_detail("simple summary", None, &[], "ckpt-1", None, None);
        assert_eq!(out, "simple summary");

        let empty_comp = CompressedCheckpoint {
            summary: "stop".into(),
            purpose: Some("stop title".into()),
            process: Some(STOP_PROCESS_PLACEHOLDER.into()),
            result: Some("stop result".into()),
            key_facts: Vec::new(),
            artifacts: Vec::new(),
            file_changes: Vec::new(),
        };
        let out2 = derive_checkpoint_detail("stop", Some(&empty_comp), &[], "ckpt-2", None, None);
        assert_eq!(out2, "stop result");
    }

    #[test]
    fn derive_checkpoint_detail_renders_structured_handoff_and_query_commands() {
        let comp = CompressedCheckpoint {
            summary: "root cause found".into(),
            purpose: Some("audit".into()),
            process: Some("Patch checkpoint_op.rs and run tests".into()),
            result: Some("Confirmed derive_checkpoint_detail dropped facts.".into()),
            key_facts: vec!["checkpoint_op.rs:196 only returned result".into()],
            artifacts: vec!["PR #347 merged".into()],
            file_changes: vec![ha_types::FileChangeRecord {
                path: "crates/ha-operators/src/checkpoint_op.rs".into(),
                added: 12,
                removed: 3,
                diff: None,
                byte_evidence: None,
            }],
        };
        let lookups = vec!["[seq=3->4] read_file crates/ha-operators/src/checkpoint_op.rs (L1-20)".into()];
        let detail = derive_checkpoint_detail(
            "root cause found",
            Some(&comp),
            &lookups,
            "ckpt-rich",
            Some(1),
            Some(12),
        );
        assert!(detail.contains("### 事实核定总结"));
        assert!(detail.contains("### 已核验事实与实测证据"));
        assert!(detail.contains("checkpoint_op.rs:196 only returned result"));
        assert!(detail.contains("### 重要成果与产物"));
        assert!(detail.contains("PR #347 merged"));
        assert!(detail.contains("crates/ha-operators/src/checkpoint_op.rs (+12/-3)"));
        assert!(detail.contains("### 下一步行动"));
        assert!(detail.contains("Patch checkpoint_op.rs and run tests"));
        assert!(detail.contains("### 文件与代码查询历史"));
        assert!(detail.contains("[seq=3->4] read_file crates/ha-operators/src/checkpoint_op.rs (L1-20)"));
        assert!(detail.contains("### 回查指引（查原记录优先于重复搜索）"));
        assert!(detail.contains("seq=1..12"));
        assert!(detail.contains("checkpoint.read(checkpointId=\"ckpt-rich\", full=true)"));
        assert!(detail.contains("checkpoint.read(checkpointId=\"ckpt-rich\", includeTrace=true, keyword=\"<关键词>\")"));
        assert!(detail.contains("checkpoint.read(seq=<seq>, full=true)"));
    }

    #[test]
    fn extract_lookup_history_pairs_seqs_dedups_and_caps() {
        let mk = |seq: u64, kind: &str, data: BTreeMap<String, Value>| ha_types::JournalEntry {
            seq,
            ts: "2026-12-27T00:00:00Z".into(),
            kind: kind.into(),
            data,
        };
        let mut entries = vec![
            mk(1, "tool.call", BTreeMap::from([
                ("callId".into(), serde_json::json!("c1")),
                ("name".into(), serde_json::json!("read_file")),
                ("arguments".into(), serde_json::json!({"path": "src/a.rs", "startLine": 1, "endLine": 50})),
            ])),
            mk(2, "tool.result", BTreeMap::from([("callId".into(), serde_json::json!("c1"))])),
            mk(3, "tool.call", BTreeMap::from([
                ("callId".into(), serde_json::json!("c2")),
                ("name".into(), serde_json::json!("code.op")),
                ("arguments".into(), serde_json::json!({"action": "search", "pattern": "derive_checkpoint_detail", "scope": "crates"})),
            ])),
            mk(4, "tool.result", BTreeMap::from([("callId".into(), serde_json::json!("c2"))])),
            mk(5, "tool.call", BTreeMap::from([
                ("callId".into(), serde_json::json!("c3")),
                ("name".into(), serde_json::json!("read_file")),
                ("arguments".into(), serde_json::json!({"path": "src/a.rs", "startLine": 1, "endLine": 50})),
            ])),
            mk(6, "tool.result", BTreeMap::from([("callId".into(), serde_json::json!("c3"))])),
        ];
        let history = extract_lookup_history_from_journal(&entries, 1, 6);
        assert_eq!(history.len(), 2);
        assert_eq!(history[0], "[seq=3->4] code.search derive_checkpoint_detail @ crates");
        assert_eq!(history[1], "[seq=5->6] read_file src/a.rs (L1-50)");

        for i in 0..70u64 {
            entries.push(mk(10 + i, "tool.call", BTreeMap::from([
                ("callId".into(), serde_json::json!(format!("bulk-{i}"))),
                ("name".into(), serde_json::json!("read_file")),
                ("arguments".into(), serde_json::json!({"path": format!("src/f{i}.rs")})),
            ])));
        }
        let capped = extract_lookup_history_from_journal(&entries, 1, 100);
        assert_eq!(capped.len(), MAX_CHECKPOINT_LOOKUP_HISTORY);
        assert!(capped.last().unwrap().contains("src/f69.rs"));
    }

    #[test]
    fn merge_helpers_carry_forward_and_deduplicate() {
        let parent = CheckpointData {
            checkpoint_id: "ckpt-parent".into(),
            lookup_history: vec![
                "[seq=1->2] read_file src/a.rs".into(),
                "[seq=3->4] read_file src/b.rs".into(),
            ],
            compressed: Some(CompressedCheckpoint {
                summary: "prev".into(),
                purpose: None,
                process: None,
                result: None,
                key_facts: vec!["Fact One".into(), "Fact Two".into()],
                artifacts: vec!["PR #1".into()],
                file_changes: Vec::new(),
            }),
            ..Default::default()
        };
        let (facts, artifacts) = merge_checkpoint_facts_and_artifacts(
            Some(&parent),
            &["fact one".into(), "Fact Three".into()],
            &["PR #2".into(), "pr #1".into()],
        );
        assert_eq!(facts, vec!["fact one", "Fact Three", "Fact Two"]);
        assert_eq!(artifacts, vec!["PR #2", "pr #1"]);

        let lookups = merge_checkpoint_lookup_history(
            Some(&parent),
            &["[seq=10->11] read_file src/a.rs".into(), "[seq=12] read_file src/c.rs".into()],
        );
        assert_eq!(
            lookups,
            vec![
                "[seq=3->4] read_file src/b.rs",
                "[seq=10->11] read_file src/a.rs",
                "[seq=12] read_file src/c.rs",
            ]
        );
    }

    #[test]
    fn spine_merge_carries_forward_across_empty_turn_end_checkpoint() {
        let rich = CheckpointData {
            checkpoint_id: "ckpt-rich".into(),
            lookup_history: vec!["[seq=1->2] read_file src/core.rs".into()],
            compressed: Some(CompressedCheckpoint {
                summary: "rich milestone".into(),
                purpose: None,
                process: None,
                result: None,
                key_facts: vec!["Fact A".into(), "Fact B".into()],
                artifacts: vec!["PR #10".into()],
                file_changes: vec![ha_types::FileChangeRecord {
                    path: "src/core.rs".into(),
                    added: 5,
                    removed: 1,
                    diff: None,
                    byte_evidence: None,
                }],
            }),
            ..Default::default()
        };
        let empty_waiting = CheckpointData {
            checkpoint_id: "ckpt-turn-end".into(),
            outcome: "succeeded".into(),
            summary: "waiting for child".into(),
            compressed: None,
            lookup_history: Vec::new(),
            ..Default::default()
        };
        let spine = [&rich, &empty_waiting];
        let (facts, artifacts) = merge_checkpoint_facts_and_artifacts_from_spine(
            &spine,
            &["Fact C".into(), "fact a".into()],
            &["PR #11".into()],
        );
        assert_eq!(facts, vec!["Fact C", "fact a", "Fact B"]);
        assert_eq!(artifacts, vec!["PR #11", "PR #10"]);

        let lookups = merge_checkpoint_lookup_history_from_spine(
            &spine,
            &["[seq=9->10] exec_command cargo test".into()],
        );
        assert_eq!(
            lookups,
            vec![
                "[seq=1->2] read_file src/core.rs",
                "[seq=9->10] exec_command cargo test",
            ]
        );

        let changes = merge_checkpoint_file_changes_from_spine(&spine, &[]);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, "src/core.rs");

        let detail = derive_checkpoint_detail(
            "rich milestone",
            rich.compressed.as_ref(),
            &rich.lookup_history,
            "ckpt-rich",
            Some(1),
            Some(10),
        );
        assert!(detail.contains("checkpoint.search(taskId=\"task-...\", query=\"<关键词>\")"));
        assert!(detail.contains("禁止用 shell/python 手翻 `~/.humanagent/tasks/`"));
    }

    #[test]
    fn derive_checkpoint_detail_renders_bounded_file_change_diffs() {
        let long_diff = (1..=40)
            .map(|i| format!("+line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let comp = CompressedCheckpoint {
            summary: "edited core".into(),
            purpose: None,
            process: None,
            result: Some("Updated two files.".into()),
            key_facts: Vec::new(),
            artifacts: Vec::new(),
            file_changes: vec![
                ha_types::FileChangeRecord {
                    path: "src/short.rs".into(),
                    added: 1,
                    removed: 1,
                    diff: Some("-old\n+new".into()),
                    byte_evidence: None,
                },
                ha_types::FileChangeRecord {
                    path: "src/long.rs".into(),
                    added: 40,
                    removed: 0,
                    diff: Some(long_diff),
                    byte_evidence: None,
                },
            ],
        };
        let detail = derive_checkpoint_detail(
            "edited core",
            Some(&comp),
            &[],
            "ckpt-diff",
            Some(1),
            Some(8),
        );
        assert!(detail.contains("### 文件变更与 Diff"));
        assert!(detail.contains("- src/short.rs (+1/-1)\n```diff\n-old\n+new\n```"));
        assert!(detail.contains("- src/long.rs (+40/-0)\n```diff\n+line 1"));
        assert!(detail.contains("+line 30"));
        assert!(!detail.contains("+line 31"));
        assert!(detail.contains(
            "共 40 行，完整 diff 见 `checkpoint.op(action=\"read\", checkpointId=\"ckpt-diff\", full=true)`"
        ));
    }

    #[test]
    fn enrich_checkpoint_from_spine_and_journal_merges_lookups_facts_artifacts_and_diffs() {
        let parent = CheckpointData {
            checkpoint_id: "ckpt-parent".into(),
            journal_from_seq: Some(1),
            journal_to_seq: Some(4),
            lookup_history: vec!["[seq=1->2] read_file src/prev.rs".into()],
            compressed: Some(CompressedCheckpoint {
                summary: "prev save".into(),
                purpose: None,
                process: None,
                result: None,
                key_facts: vec!["Prev fact".into()],
                artifacts: vec!["artifact-1".into()],
                file_changes: vec![ha_types::FileChangeRecord {
                    path: "src/prev.rs".into(),
                    added: 3,
                    removed: 1,
                    diff: Some("-a\n+b".into()),
                    byte_evidence: None,
                }],
            }),
            ..Default::default()
        };
        let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-enrich",
            "title": "enrich test",
            "directive": "verify enrichment",
            "currentOwner": "proj:explicit",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-28T00:00:00Z",
            "updatedAt": "2026-12-28T00:00:00Z",
            "activeCheckpointId": "ckpt-parent"
        }))
        .expect("valid test snapshot");
        snap.checkpoints = vec![parent];
        let entries = vec![
            ha_types::JournalEntry {
                seq: 5,
                ts: "2026-12-28T00:00:00Z".into(),
                kind: "tool.call".into(),
                data: BTreeMap::from([
                    ("callId".into(), serde_json::json!("c5")),
                    ("name".into(), serde_json::json!("code.search")),
                    ("arguments".into(), serde_json::json!({ "query": "enrich_checkpoint" })),
                ]),
            },
            ha_types::JournalEntry {
                seq: 6,
                ts: "2026-12-28T00:00:01Z".into(),
                kind: "tool.result".into(),
                data: BTreeMap::from([("callId".into(), serde_json::json!("c5"))]),
            },
        ];
        let mut prepared = prepare_checkpoint(CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: "terminal done".into(),
            turn_count: 2,
            compressed: None,
            recovery_state: None,
        });
        enrich_checkpoint_from_spine_and_journal(
            &mut prepared,
            &snap,
            &entries,
            ha_types::CheckpointKind::TurnTerminal,
            None,
        );
        let data = prepared.data();
        assert_eq!(data.parent_checkpoint_id.as_deref(), Some("ckpt-parent"));
        assert_eq!(data.journal_from_seq, Some(5));
        assert_eq!(data.journal_to_seq, Some(6));
        assert_eq!(
            data.lookup_history,
            vec![
                "[seq=1->2] read_file src/prev.rs",
                "[seq=5->6] code.search enrich_checkpoint",
            ]
        );
        let comp = data.compressed.as_ref().expect("compressed initialized");
        assert_eq!(comp.key_facts, vec!["terminal done", "Prev fact"]);
        assert_eq!(comp.artifacts, vec!["artifact-1"]);
        assert_eq!(comp.file_changes.len(), 1);
        assert_eq!(comp.file_changes[0].diff.as_deref(), Some("-a\n+b"));
        assert!(data.detail.contains("### 文件变更与 Diff"));
        assert!(data.detail.contains("### 文件与代码查询历史"));
        assert!(data.detail.contains("Prev fact"));
    }

    #[test]
    fn checkpoint_tags_dual_enrichment_and_multi_tag_filter() {
        assert_eq!(normalize_checkpoint_tag("A"), Some("goal:A".into()));
        assert_eq!(normalize_checkpoint_tag("任务B"), Some("goal:B".into()));
        assert_eq!(normalize_checkpoint_tag("#GOAL:C"), Some("goal:C".into()));
        assert_eq!(normalize_checkpoint_tag("schema-migration"), Some("schema-migration".into()));

        let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-101",
            "title": "Multi-Goal Task",
            "directive": "Run tasks",
            "currentOwner": "proj:explicit",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-28T00:00:00Z",
            "updatedAt": "2026-12-28T00:00:00Z"
        }))
        .expect("valid test snapshot");
        snap.project_id = Some("proj-alpha".into());
        snap.ticket_id = Some("ticket-99".into());
        snap.goal_patches.push(ha_types::GoalPatchEntry {
            patch_seq: 1,
            mode: ha_types::GoalPatchMode::Append,
            text: "Task A".into(),
            ts: "2026-12-28T00:01:00Z".into(),
            delivery_event_id: None,
            goal_id: Some("goal:A".into()),
            goal_status: Some("active".into()),
            linked_task_ids: Vec::new(),
        });

        // Sole active portfolio goal auto-enriches when model omits goalId/goal:* tag
        let auto_tags = enrich_checkpoint_tags(&["auth-fix".into()], None, Some(&snap));
        assert!(auto_tags.contains(&"auth-fix".to_string()));
        assert!(auto_tags.contains(&"goal:A".to_string()));
        assert!(auto_tags.contains(&"proj:proj-alpha".to_string()));
        assert!(auto_tags.contains(&"ticket:ticket-99".to_string()));
        assert!(auto_tags.contains(&"task:task-101".to_string()));

        // When 2 active goals coexist and model omits goal tag, kernel does NOT guess goal:A vs goal:B
        snap.goal_patches.push(ha_types::GoalPatchEntry {
            patch_seq: 2,
            mode: ha_types::GoalPatchMode::Append,
            text: "Task B".into(),
            ts: "2026-12-28T00:02:00Z".into(),
            delivery_event_id: None,
            goal_id: Some("goal:B".into()),
            goal_status: Some("active".into()),
            linked_task_ids: Vec::new(),
        });
        let ambiguous_tags = enrich_checkpoint_tags(&["milestone".into()], None, Some(&snap));
        assert!(!ambiguous_tags.iter().any(|t| t.starts_with("goal:")));

        let explicit_b = enrich_checkpoint_tags(&["gateway".into()], Some("B"), Some(&snap));
        assert!(explicit_b.contains(&"goal:B".to_string()));

        // Multi-tag OR union (`tags=["goal:A", "goal:B"]` or `["A", "B"]`) & AND intersection
        assert!(checkpoint_matches_tag_filter(&auto_tags, &["A".into(), "B".into()], false));
        assert!(checkpoint_matches_tag_filter(&explicit_b, &["goal:A".into(), "goal:B".into()], false));
        assert!(!checkpoint_matches_tag_filter(&explicit_b, &["goal:A".into(), "goal:B".into()], true));
        assert!(checkpoint_matches_tag_filter(&explicit_b, &["B".into(), "gateway".into()], true));
    }

    #[test]
    fn agent_save_execution_mode_table_is_total_and_gates_below_60k() {
        assert_eq!(AGENT_SAVE_EXECUTION_MODE_TABLE.len(), 6);
        assert_eq!(
            resolve_agent_save_execution_mode(true, false, false, false, true),
            AgentSaveExecutionMode::AtomicLlmSummarizeAndCompact
        );
        assert_eq!(
            resolve_agent_save_execution_mode(true, false, true, true, true),
            AgentSaveExecutionMode::AtomicLlmSummarizeAndCompact
        );
        assert_eq!(
            resolve_agent_save_execution_mode(true, false, false, true, false),
            AgentSaveExecutionMode::AtomicLlmSummarizeAndCompact
        );
        assert_eq!(
            resolve_agent_save_execution_mode_with_facts(true, false, false, true, true, false),
            AgentSaveExecutionMode::DirectSaveAndReset
        );
        assert_eq!(
            resolve_agent_save_execution_mode_with_facts(true, false, true, true, true, true),
            AgentSaveExecutionMode::DirectSaveAndReset
        );
        assert_eq!(
            resolve_agent_save_execution_mode_with_facts(true, false, false, true, true, true),
            AgentSaveExecutionMode::DirectArchiveOnly
        );
        assert_eq!(
            resolve_agent_save_execution_mode(true, false, false, true, true),
            AgentSaveExecutionMode::DirectArchiveOnly
        );
        assert_eq!(
            resolve_agent_save_execution_mode(true, true, false, true, false),
            AgentSaveExecutionMode::DirectArchiveOnly
        );
        assert_eq!(
            resolve_agent_save_execution_mode(false, false, false, true, true),
            AgentSaveExecutionMode::DirectSaveAndReset
        );
        assert_eq!(
            resolve_agent_save_execution_mode(false, true, false, true, true),
            AgentSaveExecutionMode::DirectArchiveOnly
        );
    }

    #[test]
    fn enrich_checkpoint_seeds_fallback_key_fact_only_when_empty() {
        let make_snap = || -> TaskSnapshot {
            serde_json::from_value(serde_json::json!({
                "taskId": "task-seed-kf",
                "title": "seed key fact test",
                "directive": "verify fallback seeding",
                "currentOwner": "proj:explicit",
                "ownerEpoch": 1,
                "status": "running",
                "createdAt": "2026-12-29T00:00:00Z",
                "updatedAt": "2026-12-29T00:00:00Z"
            }))
            .expect("valid test snapshot")
        };

        // 1. Seeds from compressed.result (preferred over summary), normalized and capped at 600 chars.
        let long_result = format!("  {}  ", "fact-word ".repeat(75));
        let mut prepared_res = prepare_checkpoint(CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: "short summary".into(),
            turn_count: 1,
            compressed: Some(CompressedCheckpoint {
                summary: "short summary".into(),
                purpose: Some("purpose".into()),
                process: None,
                result: Some(long_result),
                key_facts: Vec::new(),
                artifacts: Vec::new(),
                file_changes: Vec::new(),
            }),
            recovery_state: None,
        });
        enrich_checkpoint_from_spine_and_journal(
            &mut prepared_res,
            &make_snap(),
            &[],
            ha_types::CheckpointKind::TurnTerminal,
            None,
        );
        let res_facts = &prepared_res.data().compressed.as_ref().unwrap().key_facts;
        assert_eq!(res_facts.len(), 1);
        assert_eq!(res_facts[0].chars().count(), 600);
        assert!(res_facts[0].ends_with('…'));
        assert!(res_facts[0].starts_with("fact-word "));

        // 2. Falls back to summary when compressed is None.
        let mut prepared_sum = prepare_checkpoint(CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: "  summary   with\nnewlines  ".into(),
            turn_count: 1,
            compressed: None,
            recovery_state: None,
        });
        enrich_checkpoint_from_spine_and_journal(
            &mut prepared_sum,
            &make_snap(),
            &[],
            ha_types::CheckpointKind::TurnTerminal,
            None,
        );
        let sum_facts = &prepared_sum.data().compressed.as_ref().unwrap().key_facts;
        assert_eq!(sum_facts, &vec!["summary with newlines".to_string()]);

        // 3. Does not seed when explicit key_facts or spine key_facts already exist.
        let mut snap_with_spine = make_snap();
        snap_with_spine.active_checkpoint_id = Some("ckpt-p".into());
        snap_with_spine.checkpoints.push(CheckpointData {
            checkpoint_id: "ckpt-p".into(),
            compressed: Some(CompressedCheckpoint {
                summary: "parent".into(),
                purpose: None,
                process: None,
                result: None,
                key_facts: vec!["Prev fact".into()],
                artifacts: Vec::new(),
                file_changes: Vec::new(),
            }),
            ..Default::default()
        });
        let mut prepared_spine = prepare_checkpoint(CommitCheckpointInput {
            outcome: "succeeded".into(),
            summary: "new summary".into(),
            turn_count: 2,
            compressed: Some(CompressedCheckpoint {
                summary: "new summary".into(),
                purpose: None,
                process: None,
                result: Some("new result".into()),
                key_facts: Vec::new(),
                artifacts: Vec::new(),
                file_changes: Vec::new(),
            }),
            recovery_state: None,
        });
        enrich_checkpoint_from_spine_and_journal(
            &mut prepared_spine,
            &snap_with_spine,
            &[],
            ha_types::CheckpointKind::TurnTerminal,
            None,
        );
        assert_eq!(
            prepared_spine.data().compressed.as_ref().unwrap().key_facts,
            vec!["new result".to_string(), "Prev fact".to_string()]
        );

        // 4. Blank or STOP_PROCESS_PLACEHOLDER stays empty.
        let mut prepared_blank = prepare_checkpoint(CommitCheckpointInput {
            outcome: "stopped".into(),
            summary: "   ".into(),
            turn_count: 1,
            compressed: Some(CompressedCheckpoint {
                summary: "   ".into(),
                purpose: None,
                process: None,
                result: Some(STOP_PROCESS_PLACEHOLDER.into()),
                key_facts: Vec::new(),
                artifacts: Vec::new(),
                file_changes: Vec::new(),
            }),
            recovery_state: None,
        });
        enrich_checkpoint_from_spine_and_journal(
            &mut prepared_blank,
            &make_snap(),
            &[],
            ha_types::CheckpointKind::TurnTerminal,
            None,
        );
        assert!(prepared_blank.data().compressed.as_ref().unwrap().key_facts.is_empty());
    }

    #[test]
    fn rotated_checkpoint_parses_structured_json_summary() {
        let json_summary = r#"```json
{
  "title": "Phase 1 Done",
  "conclusion": "Core path verified end-to-end",
  "verifiedFacts": ["a.rs:10 checked"],
  "artifacts": ["commit-1"],
  "nextGoal": "Phase 2",
  "errorsAndCorrections": ["fixed race condition"],
  "criticalContext": ["keep API stable"]
}
```"#;
        let draft = crate::subjects::s5_turn_context_plan::prepare_rotated_checkpoint_draft_input_pure(
            &crate::subjects::s5_turn_context_plan::DEFAULT_TURN_CONTEXT_POLICY_TABLE,
            120,
            10_000,
            3,
            "Fallback title",
            crate::wasm_chips::budget::RotationReason::ContextThresholdExceeded,
            &[],
            json_summary,
        )
        .expect("structured JSON summary must succeed");
        let comp = draft.compressed.expect("compressed checkpoint");
        assert_eq!(comp.purpose.as_deref(), Some("Phase 1 Done"));
        assert_eq!(comp.process.as_deref(), Some("Phase 2"));
        assert_eq!(comp.key_facts, vec!["a.rs:10 checked".to_string()]);
        assert_eq!(comp.artifacts, vec!["commit-1".to_string()]);
        let result = comp.result.unwrap_or_default();
        assert!(result.contains("Core path verified end-to-end"));
        assert!(result.contains("fixed race condition"));
        assert!(result.contains("keep API stable"));
    }
}

