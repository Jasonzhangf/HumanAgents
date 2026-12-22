//! Pure Table-Driven FSM & Decision Operators for:
//! 1. Active Running Task Stall Watchdog (`detect_stalled_active_tasks`)
//! 2. Zombie Internal Blocked & Non-Blocked Lifecycle Recovery (`detect_zombie_lifecycle_tasks`)
//! 3. 5-Phase State-Anomaly & Child-Wave Settlement Sweep (`inspect_task_anomalies`)

use ha_types::{TaskStage, TaskStatus};
use serde::{Deserialize, Serialize};

pub const ZOMBIE_COORD_MAX_WAKES: u32 = 2;
pub const ANOMALY_WAVE_FRESHNESS_SECS: i64 = 86_400;
pub const MAX_REVIEW_WAKEUP_ATTEMPTS: u32 = 3;
pub const REVIEW_WAKEUP_RETRY_COOLDOWN_SECS: i64 = 180;

// ---------------------------------------------------------------------------
// 1. Active Running Task Stall Watchdog FSM
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StallWatchdogState {
    Active,
    Stalled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StallWatchdogOp {
    Noop,
    RestartOnce,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StallWatchdogThreshold {
    Below,
    Reached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StallWatchdogRule {
    fact: StallWatchdogThreshold,
    retry_backoff_pending: Option<bool>,
    restart_already_recorded: Option<bool>,
    state: StallWatchdogState,
    op: StallWatchdogOp,
}

#[derive(Debug, Clone, Copy)]
struct StallWatchdogFacts {
    idle_secs: i64,
    threshold_secs: u64,
}

// @table:decisions object=StallWatchdog module=stall-watchdog
const STALL_WATCHDOG_TABLE: &[StallWatchdogRule] = &[
    StallWatchdogRule {
        fact: StallWatchdogThreshold::Below,
        retry_backoff_pending: None,
        restart_already_recorded: None,
        state: StallWatchdogState::Active,
        op: StallWatchdogOp::Noop,
    },
    StallWatchdogRule {
        fact: StallWatchdogThreshold::Reached,
        retry_backoff_pending: Some(true),
        restart_already_recorded: None,
        state: StallWatchdogState::Stalled,
        op: StallWatchdogOp::Noop,
    },
    StallWatchdogRule {
        fact: StallWatchdogThreshold::Reached,
        retry_backoff_pending: Some(false),
        restart_already_recorded: Some(true),
        state: StallWatchdogState::Stalled,
        op: StallWatchdogOp::Noop,
    },
    StallWatchdogRule {
        fact: StallWatchdogThreshold::Reached,
        retry_backoff_pending: Some(false),
        restart_already_recorded: Some(false),
        state: StallWatchdogState::Stalled,
        op: StallWatchdogOp::RestartOnce,
    },
];

fn select_stall_watchdog_rule(
    facts: StallWatchdogFacts,
    retry_backoff_pending: bool,
    restart_already_recorded: bool,
) -> Option<&'static StallWatchdogRule> {
    let (now_ticks, anchor_ticks) = if facts.idle_secs >= 0 {
        (facts.idle_secs as u64, 0)
    } else {
        (0, facts.idle_secs.unsigned_abs())
    };
    let window = crate::shared_chips::eval_shared_time_window(
        now_ticks,
        anchor_ticks,
        facts.threshold_secs,
    );
    let threshold_reached = facts.idle_secs >= 0 && window.expired;
    appsdk_table_engine::find_rule(STALL_WATCHDOG_TABLE, |rule| {
        let threshold_matches = match rule.fact {
            StallWatchdogThreshold::Below => !threshold_reached,
            StallWatchdogThreshold::Reached => threshold_reached,
        };
        threshold_matches
            && rule
                .retry_backoff_pending
                .is_none_or(|expected| expected == retry_backoff_pending)
            && rule
                .restart_already_recorded
                .is_none_or(|expected| expected == restart_already_recorded)
    })
    .expect("STALL_WATCHDOG_TABLE rules must be disjoint")
}




#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StallCandidateDisposition {
    SkipDelegatedStandby,
    EvaluateLeafStall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StallCandidateFacts {
    pub has_inflight_delegations: bool,
    pub is_active_turn_in_memory: bool,
    pub callchain_stalled_leaf_is_self: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StallCandidateRule {
    pub has_inflight_delegations: Option<bool>,
    pub is_active_turn_in_memory: Option<bool>,
    pub callchain_stalled_leaf_is_self: Option<bool>,
    pub disposition: StallCandidateDisposition,
    pub rationale: &'static str,
}

// @table:decisions object=StallCandidateEligibility module=stall-watchdog
pub const STALL_CANDIDATE_ELIGIBILITY_TABLE: &[StallCandidateRule] = &[
    StallCandidateRule {
        has_inflight_delegations: Some(false),
        is_active_turn_in_memory: None,
        callchain_stalled_leaf_is_self: None,
        disposition: StallCandidateDisposition::EvaluateLeafStall,
        rationale: "无在途子任务或跨项目工单的叶子执行任务由自身承担进展看门狗检测",
    },
    StallCandidateRule {
        has_inflight_delegations: Some(true),
        is_active_turn_in_memory: Some(false),
        callchain_stalled_leaf_is_self: None,
        disposition: StallCandidateDisposition::SkipDelegatedStandby,
        rationale: "已通过 turn.end 进入委派待命（不在 active 推理池）的父任务绝不触发自唤醒或连坐熔断",
    },
    StallCandidateRule {
        has_inflight_delegations: Some(true),
        is_active_turn_in_memory: Some(true),
        callchain_stalled_leaf_is_self: Some(false),
        disposition: StallCandidateDisposition::SkipDelegatedStandby,
        rationale: "存在在途子任务且调用链进展正常或卡滞点位于下游叶子子任务时，仅处置下游叶子节点，跳过父任务",
    },
    StallCandidateRule {
        has_inflight_delegations: Some(true),
        is_active_turn_in_memory: Some(true),
        callchain_stalled_leaf_is_self: Some(true),
        disposition: StallCandidateDisposition::EvaluateLeafStall,
        rationale: "父任务自身仍占着 active 推理槽位且调用链判定卡滞点就是父任务自身（无活跃本地子任务）时执行自愈",
    },
];

pub fn evaluate_stall_candidate_eligibility(
    facts: StallCandidateFacts,
) -> StallCandidateDisposition {
    let matches_facts = |rule: &StallCandidateRule| {
        rule.has_inflight_delegations
            .is_none_or(|v| v == facts.has_inflight_delegations)
            && rule.is_active_turn_in_memory
                .is_none_or(|v| v == facts.is_active_turn_in_memory)
            && rule.callchain_stalled_leaf_is_self
                .is_none_or(|v| v == facts.callchain_stalled_leaf_is_self)
    };
    appsdk_table_engine::find_rule(STALL_CANDIDATE_ELIGIBILITY_TABLE, matches_facts)
        .expect("STALL_CANDIDATE_ELIGIBILITY_TABLE rules must be disjoint")
        .expect("STALL_CANDIDATE_ELIGIBILITY_TABLE must be exhaustive")
        .disposition
}

pub fn evaluate_stall_watchdog_step(
    idle_secs: i64,
    threshold_secs: u64,
    retry_backoff_pending: bool,
    restart_already_recorded: bool,
) -> (StallWatchdogState, StallWatchdogOp, StallWatchdogState) {
    select_stall_watchdog_rule(
        StallWatchdogFacts { idle_secs, threshold_secs },
        retry_backoff_pending,
        restart_already_recorded,
    )
        .map(|rule| (rule.state, rule.op, rule.state))
        .unwrap_or((
            StallWatchdogState::Active,
            StallWatchdogOp::Noop,
            StallWatchdogState::Active,
        ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StallProgressEventRule {
    pub fact: &'static str,
    pub requires_success: bool,
}

// @table:decisions object=StallProgressEvent module=stall-watchdog
pub const STALL_PROGRESS_EVENT_TABLE: &[StallProgressEventRule] = &[
    StallProgressEventRule { fact: "model.text", requires_success: false },
    StallProgressEventRule { fact: "model.reasoning", requires_success: false },
    StallProgressEventRule { fact: "checkpoint", requires_success: false },
    StallProgressEventRule { fact: "task.input", requires_success: false },
    StallProgressEventRule { fact: "tool.result", requires_success: true },
];

pub fn is_stall_progress_event(event_kind: &str, succeeded: Option<bool>) -> bool {
    appsdk_table_engine::find_rule(STALL_PROGRESS_EVENT_TABLE, |rule| {
        rule.fact == event_kind && (!rule.requires_success || succeeded == Some(true))
    })
    .expect("STALL_PROGRESS_EVENT_TABLE rules must be disjoint")
    .is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskExecutionActivityEventRule {
    pub fact: &'static str,
}

// @table:decisions object=TaskExecutionActivityEvent module=stall-watchdog
pub const TASK_EXECUTION_ACTIVITY_EVENT_TABLE: &[TaskExecutionActivityEventRule] = &[
    TaskExecutionActivityEventRule { fact: "model.request" },
    TaskExecutionActivityEventRule { fact: "model.text" },
    TaskExecutionActivityEventRule { fact: "model.reasoning" },
    TaskExecutionActivityEventRule { fact: "tool.call" },
    TaskExecutionActivityEventRule { fact: "tool.result" },
    TaskExecutionActivityEventRule { fact: "task.retry" },
    TaskExecutionActivityEventRule { fact: "task.empty_response_retry" },
    TaskExecutionActivityEventRule { fact: "provider.failover" },
    TaskExecutionActivityEventRule { fact: "checkpoint" },
    TaskExecutionActivityEventRule { fact: "task.input" },
    TaskExecutionActivityEventRule { fact: "task.started" },
];

pub fn is_execution_activity_event(event_kind: &str) -> bool {
    appsdk_table_engine::find_rule(TASK_EXECUTION_ACTIVITY_EVENT_TABLE, |rule| {
        rule.fact == event_kind
    })
    .ok()
    .flatten()
    .is_some()
}

// ---------------------------------------------------------------------------
// 2. Zombie Internal Blocked Coordination Watchdog FSM
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZombieCoordState {
    FreshOrHumanWait,
    ReadyEscalateHumanTimeoutCeo,
    ReadyEscalateHumanSecondTimeoutCeo,
    CooldownActive,
    ReadyWakeOwner,
    ExhaustedTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZombieCoordOp {
    Noop,
    WakeOwner,
    EscalateHumanTimeoutToCeo,
    EscalateHumanSecondTimeoutToCeo,
    ConvergeFailed,
}

#[derive(Debug, Clone, Copy)]
pub struct ZombieCoordFacts {
    pub requires_human: bool,
    pub human_wait_ceo_timeout_eligible: bool,
    pub human_wait_ceo_second_timeout_eligible: bool,
    pub has_live_adjudication: bool,
    pub prev_attempts: u32,
    pub cooldown_elapsed: bool,
}

impl ZombieCoordFacts {
    pub const fn internal_blocked(
        has_live_adjudication: bool,
        prev_attempts: u32,
        cooldown_elapsed: bool,
    ) -> Self {
        Self {
            requires_human: false,
            human_wait_ceo_timeout_eligible: false,
            human_wait_ceo_second_timeout_eligible: false,
            has_live_adjudication,
            prev_attempts,
            cooldown_elapsed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ZombieCoordAttemptCount {
    Any,
    Zero,
    Positive,
    PositiveBelowLimit,
    AtOrAboveLimit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ZombieCoordRule {
    requires_human: Option<bool>,
    human_wait_ceo_timeout_eligible: Option<bool>,
    human_wait_ceo_second_timeout_eligible: Option<bool>,
    has_live_adjudication: Option<bool>,
    attempt_count: ZombieCoordAttemptCount,
    cooldown_elapsed: Option<bool>,
    state: ZombieCoordState,
    op: ZombieCoordOp,
    next: ZombieCoordState,
}

// @table:decisions object=ZombieCoord module=stall-watchdog
// Internal non-human blocked tasks NEVER escalate to CEO (wake owner up to limit, then ConvergeFailed).
// Human-wait interactions on non-global Explicit agents escalate to CEO in two 5-minute stages:
//   Stage 1: check USER.md habits (approve/reject only if covered, else notify user via QQ Bot).
//   Stage 2: after second timeout without user reply, decide autonomously if non-dangerous and report.
const ZOMBIE_COORD_TABLE: &[ZombieCoordRule] = &[
    ZombieCoordRule {
        requires_human: Some(true),
        human_wait_ceo_timeout_eligible: Some(true),
        human_wait_ceo_second_timeout_eligible: None,
        has_live_adjudication: None,
        attempt_count: ZombieCoordAttemptCount::Any,
        cooldown_elapsed: None,
        state: ZombieCoordState::ReadyEscalateHumanTimeoutCeo,
        op: ZombieCoordOp::EscalateHumanTimeoutToCeo,
        next: ZombieCoordState::FreshOrHumanWait,
    },
    ZombieCoordRule {
        requires_human: Some(true),
        human_wait_ceo_timeout_eligible: Some(false),
        human_wait_ceo_second_timeout_eligible: Some(true),
        has_live_adjudication: None,
        attempt_count: ZombieCoordAttemptCount::Any,
        cooldown_elapsed: None,
        state: ZombieCoordState::ReadyEscalateHumanSecondTimeoutCeo,
        op: ZombieCoordOp::EscalateHumanSecondTimeoutToCeo,
        next: ZombieCoordState::FreshOrHumanWait,
    },
    ZombieCoordRule {
        requires_human: Some(true),
        human_wait_ceo_timeout_eligible: Some(false),
        human_wait_ceo_second_timeout_eligible: Some(false),
        has_live_adjudication: None,
        attempt_count: ZombieCoordAttemptCount::Any,
        cooldown_elapsed: None,
        state: ZombieCoordState::FreshOrHumanWait,
        op: ZombieCoordOp::Noop,
        next: ZombieCoordState::FreshOrHumanWait,
    },
    ZombieCoordRule {
        requires_human: Some(false),
        human_wait_ceo_timeout_eligible: None,
        human_wait_ceo_second_timeout_eligible: None,
        has_live_adjudication: Some(true),
        attempt_count: ZombieCoordAttemptCount::Any,
        cooldown_elapsed: None,
        state: ZombieCoordState::FreshOrHumanWait,
        op: ZombieCoordOp::Noop,
        next: ZombieCoordState::FreshOrHumanWait,
    },
    ZombieCoordRule {
        requires_human: Some(false),
        human_wait_ceo_timeout_eligible: None,
        human_wait_ceo_second_timeout_eligible: None,
        has_live_adjudication: Some(false),
        attempt_count: ZombieCoordAttemptCount::Positive,
        cooldown_elapsed: Some(false),
        state: ZombieCoordState::CooldownActive,
        op: ZombieCoordOp::Noop,
        next: ZombieCoordState::CooldownActive,
    },
    ZombieCoordRule {
        requires_human: Some(false),
        human_wait_ceo_timeout_eligible: None,
        human_wait_ceo_second_timeout_eligible: None,
        has_live_adjudication: Some(false),
        attempt_count: ZombieCoordAttemptCount::AtOrAboveLimit,
        cooldown_elapsed: Some(true),
        state: ZombieCoordState::ExhaustedTimeout,
        op: ZombieCoordOp::ConvergeFailed,
        next: ZombieCoordState::ExhaustedTimeout,
    },
    ZombieCoordRule {
        requires_human: Some(false),
        human_wait_ceo_timeout_eligible: None,
        human_wait_ceo_second_timeout_eligible: None,
        has_live_adjudication: Some(false),
        attempt_count: ZombieCoordAttemptCount::Zero,
        cooldown_elapsed: None,
        state: ZombieCoordState::ReadyWakeOwner,
        op: ZombieCoordOp::WakeOwner,
        next: ZombieCoordState::CooldownActive,
    },
    ZombieCoordRule {
        requires_human: Some(false),
        human_wait_ceo_timeout_eligible: None,
        human_wait_ceo_second_timeout_eligible: None,
        has_live_adjudication: Some(false),
        attempt_count: ZombieCoordAttemptCount::PositiveBelowLimit,
        cooldown_elapsed: Some(true),
        state: ZombieCoordState::ReadyWakeOwner,
        op: ZombieCoordOp::WakeOwner,
        next: ZombieCoordState::CooldownActive,
    },
];

fn zombie_coord_rule_matches(rule: &ZombieCoordRule, facts: &ZombieCoordFacts) -> bool {
    rule.requires_human
        .is_none_or(|value| value == facts.requires_human)
        && rule
            .human_wait_ceo_timeout_eligible
            .is_none_or(|value| value == facts.human_wait_ceo_timeout_eligible)
        && rule
            .human_wait_ceo_second_timeout_eligible
            .is_none_or(|value| value == facts.human_wait_ceo_second_timeout_eligible)
        && rule
            .has_live_adjudication
            .is_none_or(|value| value == facts.has_live_adjudication)
        && match rule.attempt_count {
            ZombieCoordAttemptCount::Any => true,
            ZombieCoordAttemptCount::Zero => facts.prev_attempts == 0,
            ZombieCoordAttemptCount::Positive => facts.prev_attempts > 0,
            ZombieCoordAttemptCount::PositiveBelowLimit => {
                facts.prev_attempts > 0 && facts.prev_attempts < ZOMBIE_COORD_MAX_WAKES
            }
            ZombieCoordAttemptCount::AtOrAboveLimit => {
                facts.prev_attempts >= ZOMBIE_COORD_MAX_WAKES
            }
        }
        && rule
            .cooldown_elapsed
            .is_none_or(|value| value == facts.cooldown_elapsed)
}




pub fn evaluate_zombie_coord_step(
    facts: &ZombieCoordFacts,
) -> (ZombieCoordState, ZombieCoordOp, ZombieCoordState) {
    let rule = appsdk_table_engine::find_rule(ZOMBIE_COORD_TABLE, |rule| {
        zombie_coord_rule_matches(rule, facts)
    })
    .expect("ZOMBIE_COORD_TABLE rules must be disjoint")
    .expect("ZOMBIE_COORD_TABLE must be exhaustive");
    (rule.state, rule.op, rule.next)
}

// ---------------------------------------------------------------------------
// 3. Zombie Non-Blocked Lifecycle Recovery Table (`ReadyForReview` & `Queued`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ZombieNonBlockedAction {
    Skip,
    WakeAliveParentForReview,
    CoalesceExplicitHubReviewNotice,
    CoalesceExplicitHubFailedDepNotice,
    ReEnqueueDroppedQueuedTask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZombieNonBlockedFacts {
    pub is_ready_for_review: bool,
    pub is_queued: bool,
    pub has_live_children: bool,
    pub already_deduped: bool,
    pub has_alive_parent: bool,
    pub has_failed_deps: bool,
    pub in_queue: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZombieNonBlockedRule {
    pub is_ready_for_review: Option<bool>,
    pub is_queued: Option<bool>,
    pub has_live_children: Option<bool>,
    pub already_deduped: Option<bool>,
    pub has_alive_parent: Option<bool>,
    pub has_failed_deps: Option<bool>,
    pub in_queue: Option<bool>,
    pub action: ZombieNonBlockedAction,
}

// @table:decisions object=ZombieLifecycleNonBlocked module=stall-watchdog
pub const ZOMBIE_NON_BLOCKED_RECOVERY_TABLE: &[ZombieNonBlockedRule] = &[
    // ReadyForReview with live children cannot close yet -> Skip.
    ZombieNonBlockedRule {
        is_ready_for_review: Some(true),
        is_queued: None,
        has_live_children: Some(true),
        already_deduped: None,
        has_alive_parent: None,
        has_failed_deps: None,
        in_queue: None,
        action: ZombieNonBlockedAction::Skip,
    },
    // ReadyForReview already deduped for this updated_at -> Skip.
    ZombieNonBlockedRule {
        is_ready_for_review: Some(true),
        is_queued: None,
        has_live_children: Some(false),
        already_deduped: Some(true),
        has_alive_parent: None,
        has_failed_deps: None,
        in_queue: None,
        action: ZombieNonBlockedAction::Skip,
    },
    // ReadyForReview with alive parent -> wake parent directly via append-only task.input.
    ZombieNonBlockedRule {
        is_ready_for_review: Some(true),
        is_queued: None,
        has_live_children: Some(false),
        already_deduped: Some(false),
        has_alive_parent: Some(true),
        has_failed_deps: None,
        in_queue: None,
        action: ZombieNonBlockedAction::WakeAliveParentForReview,
    },
    // ReadyForReview orphan (no alive parent) -> coalesce notice onto project Explicit/CEO hub.
    ZombieNonBlockedRule {
        is_ready_for_review: Some(true),
        is_queued: None,
        has_live_children: Some(false),
        already_deduped: Some(false),
        has_alive_parent: Some(false),
        has_failed_deps: None,
        in_queue: None,
        action: ZombieNonBlockedAction::CoalesceExplicitHubReviewNotice,
    },
    // Queued with failed/stopped upstream dependency, already notified -> Skip.
    ZombieNonBlockedRule {
        is_ready_for_review: Some(false),
        is_queued: Some(true),
        has_live_children: None,
        already_deduped: Some(true),
        has_alive_parent: None,
        has_failed_deps: Some(true),
        in_queue: None,
        action: ZombieNonBlockedAction::Skip,
    },
    // Queued with failed/stopped upstream dependency, first time -> coalesce notice onto Explicit/CEO hub.
    ZombieNonBlockedRule {
        is_ready_for_review: Some(false),
        is_queued: Some(true),
        has_live_children: None,
        already_deduped: Some(false),
        has_alive_parent: None,
        has_failed_deps: Some(true),
        in_queue: None,
        action: ZombieNonBlockedAction::CoalesceExplicitHubFailedDepNotice,
    },
    // Queued without failed dependencies and dropped from memory queue -> re-enqueue.
    ZombieNonBlockedRule {
        is_ready_for_review: Some(false),
        is_queued: Some(true),
        has_live_children: None,
        already_deduped: None,
        has_alive_parent: None,
        has_failed_deps: Some(false),
        in_queue: Some(false),
        action: ZombieNonBlockedAction::ReEnqueueDroppedQueuedTask,
    },
];

pub fn evaluate_zombie_non_blocked_recovery(
    facts: ZombieNonBlockedFacts,
) -> ZombieNonBlockedAction {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(ZOMBIE_NON_BLOCKED_RECOVERY_TABLE, |r| {
        m(r.is_ready_for_review, facts.is_ready_for_review)
            && m(r.is_queued, facts.is_queued)
            && m(r.has_live_children, facts.has_live_children)
            && m(r.already_deduped, facts.already_deduped)
            && m(r.has_alive_parent, facts.has_alive_parent)
            && m(r.has_failed_deps, facts.has_failed_deps)
            && m(r.in_queue, facts.in_queue)
    })
    .expect("ZOMBIE_NON_BLOCKED_RECOVERY_TABLE rules must be disjoint")
    .map(|r| r.action)
    .unwrap_or(ZombieNonBlockedAction::Skip)
}

// ---------------------------------------------------------------------------
// 4. 5-Phase Anomaly Repair Decision Tables (`inspect_task_anomalies`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OrphanLivePoolAction {
    Skip,
    NotifyHolderOnly,
    NotifyHolderAndCreator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrphanLivePoolFacts {
    pub archived: bool,
    pub is_stage_closed: bool,
    pub is_orphan_live_candidate: bool,
    pub in_active_or_queue: bool,
    pub already_notified: bool,
    pub has_distinct_creator: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrphanLivePoolRule {
    pub archived: Option<bool>,
    pub is_stage_closed: Option<bool>,
    pub is_orphan_live_candidate: Option<bool>,
    pub in_active_or_queue: Option<bool>,
    pub already_notified: Option<bool>,
    pub has_distinct_creator: Option<bool>,
    pub action: OrphanLivePoolAction,
}

// @table:decisions object=OrphanLivePoolAnomaly module=stall-watchdog
pub const ORPHAN_LIVE_POOL_ANOMALY_TABLE: &[OrphanLivePoolRule] = &[
    OrphanLivePoolRule {
        archived: Some(false),
        is_stage_closed: Some(false),
        is_orphan_live_candidate: Some(true),
        in_active_or_queue: Some(false),
        already_notified: Some(false),
        has_distinct_creator: Some(true),
        action: OrphanLivePoolAction::NotifyHolderAndCreator,
    },
    OrphanLivePoolRule {
        archived: Some(false),
        is_stage_closed: Some(false),
        is_orphan_live_candidate: Some(true),
        in_active_or_queue: Some(false),
        already_notified: Some(false),
        has_distinct_creator: Some(false),
        action: OrphanLivePoolAction::NotifyHolderOnly,
    },
];

pub fn evaluate_orphan_live_pool_anomaly(facts: OrphanLivePoolFacts) -> OrphanLivePoolAction {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(ORPHAN_LIVE_POOL_ANOMALY_TABLE, |r| {
        m(r.archived, facts.archived)
            && m(r.is_stage_closed, facts.is_stage_closed)
            && m(r.is_orphan_live_candidate, facts.is_orphan_live_candidate)
            && m(r.in_active_or_queue, facts.in_active_or_queue)
            && m(r.already_notified, facts.already_notified)
            && m(r.has_distinct_creator, facts.has_distinct_creator)
    })
    .expect("ORPHAN_LIVE_POOL_ANOMALY_TABLE rules must be disjoint")
    .map(|r| r.action)
    .unwrap_or(OrphanLivePoolAction::Skip)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AbnormalChildAlertAction {
    Skip,
    AlertParentImmediate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbnormalChildAlertFacts {
    pub child_archived: bool,
    pub is_abnormal_child_status: bool,
    pub has_open_parent: bool,
    pub already_notified: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AbnormalChildAlertRule {
    pub child_archived: Option<bool>,
    pub is_abnormal_child_status: Option<bool>,
    pub has_open_parent: Option<bool>,
    pub already_notified: Option<bool>,
    pub action: AbnormalChildAlertAction,
}

// @table:decisions object=AbnormalChildAlert module=stall-watchdog
pub const ABNORMAL_CHILD_ALERT_TABLE: &[AbnormalChildAlertRule] = &[
    AbnormalChildAlertRule {
        child_archived: Some(false),
        is_abnormal_child_status: Some(true),
        has_open_parent: Some(true),
        already_notified: Some(false),
        action: AbnormalChildAlertAction::AlertParentImmediate,
    },
];

pub fn evaluate_abnormal_child_alert(facts: AbnormalChildAlertFacts) -> AbnormalChildAlertAction {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(ABNORMAL_CHILD_ALERT_TABLE, |r| {
        m(r.child_archived, facts.child_archived)
            && m(r.is_abnormal_child_status, facts.is_abnormal_child_status)
            && m(r.has_open_parent, facts.has_open_parent)
            && m(r.already_notified, facts.already_notified)
    })
    .expect("ABNORMAL_CHILD_ALERT_TABLE rules must be disjoint")
    .map(|r| r.action)
    .unwrap_or(AbnormalChildAlertAction::Skip)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildWaveSettlementAction {
    Skip,
    ScheduleActivePendingRequeue,
    WakeAndEnqueueParent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChildWaveSettlementFacts {
    pub parent_eligible: bool,
    pub all_children_settled: bool,
    pub within_freshness_window: bool,
    pub has_newly_settled_children: bool,
    pub wave_already_woken: bool,
    pub parent_in_active: bool,
    pub parent_in_queue: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildWaveSettlementRule {
    pub parent_eligible: Option<bool>,
    pub all_children_settled: Option<bool>,
    pub within_freshness_window: Option<bool>,
    pub has_newly_settled_children: Option<bool>,
    pub wave_already_woken: Option<bool>,
    pub parent_in_active: Option<bool>,
    pub parent_in_queue: Option<bool>,
    pub action: ChildWaveSettlementAction,
}

// @table:decisions object=ChildWaveSettlement module=stall-watchdog
pub const CHILD_WAVE_SETTLEMENT_TABLE: &[ChildWaveSettlementRule] = &[
    ChildWaveSettlementRule {
        parent_eligible: Some(true),
        all_children_settled: Some(true),
        within_freshness_window: Some(true),
        has_newly_settled_children: Some(true),
        wave_already_woken: Some(false),
        parent_in_active: Some(true),
        parent_in_queue: None,
        action: ChildWaveSettlementAction::ScheduleActivePendingRequeue,
    },
    ChildWaveSettlementRule {
        parent_eligible: Some(true),
        all_children_settled: Some(true),
        within_freshness_window: Some(true),
        has_newly_settled_children: Some(true),
        wave_already_woken: Some(false),
        parent_in_active: Some(false),
        parent_in_queue: Some(false),
        action: ChildWaveSettlementAction::WakeAndEnqueueParent,
    },
];

pub fn is_parent_eligible_for_child_wave_wakeup(
    archived: bool,
    stage: Option<TaskStage>,
    status: TaskStatus,
) -> bool {
    !archived
        && stage != Some(TaskStage::Closed)
        && !status.is_terminal()
        && !matches!(
            status,
            TaskStatus::Waiting | TaskStatus::Blocked | TaskStatus::ReadyForReview
        )
}

pub fn is_child_status_settled_for_wave(status: TaskStatus) -> bool {
    matches!(
        status,
        TaskStatus::Succeeded
            | TaskStatus::ReadyForReview
            | TaskStatus::Failed
            | TaskStatus::Stopped
            | TaskStatus::Blocked
    )
}

pub fn evaluate_child_wave_settlement(
    facts: ChildWaveSettlementFacts,
) -> ChildWaveSettlementAction {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(CHILD_WAVE_SETTLEMENT_TABLE, |r| {
        m(r.parent_eligible, facts.parent_eligible)
            && m(r.all_children_settled, facts.all_children_settled)
            && m(r.within_freshness_window, facts.within_freshness_window)
            && m(
                r.has_newly_settled_children,
                facts.has_newly_settled_children,
            )
            && m(r.wave_already_woken, facts.wave_already_woken)
            && m(r.parent_in_active, facts.parent_in_active)
            && m(r.parent_in_queue, facts.parent_in_queue)
    })
    .expect("CHILD_WAVE_SETTLEMENT_TABLE rules must be disjoint")
    .map(|r| r.action)
    .unwrap_or(ChildWaveSettlementAction::Skip)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildWaveContinuationItemAction {
    SkipNeverExecutedDead,
    SkipAlreadyReported,
    Include,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChildWaveContinuationItemFacts {
    pub is_zero_turn_dead: bool,
    pub already_reported_in_prev_wave: bool,
    pub delivery_consumed_by_parent: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildWaveContinuationItemRule {
    pub is_zero_turn_dead: Option<bool>,
    pub already_reported_in_prev_wave: Option<bool>,
    pub delivery_consumed_by_parent: Option<bool>,
    pub action: ChildWaveContinuationItemAction,
}

// @table:decisions object=ChildWaveContinuationItem module=stall-watchdog
pub const CHILD_WAVE_CONTINUATION_ITEM_TABLE: &[ChildWaveContinuationItemRule] = &[
    ChildWaveContinuationItemRule {
        is_zero_turn_dead: Some(true),
        already_reported_in_prev_wave: None,
        delivery_consumed_by_parent: None,
        action: ChildWaveContinuationItemAction::SkipNeverExecutedDead,
    },
    ChildWaveContinuationItemRule {
        is_zero_turn_dead: Some(false),
        already_reported_in_prev_wave: Some(true),
        delivery_consumed_by_parent: None,
        action: ChildWaveContinuationItemAction::SkipAlreadyReported,
    },
    ChildWaveContinuationItemRule {
        is_zero_turn_dead: Some(false),
        already_reported_in_prev_wave: Some(false),
        delivery_consumed_by_parent: Some(true),
        action: ChildWaveContinuationItemAction::SkipAlreadyReported,
    },
    ChildWaveContinuationItemRule {
        is_zero_turn_dead: Some(false),
        already_reported_in_prev_wave: Some(false),
        delivery_consumed_by_parent: Some(false),
        action: ChildWaveContinuationItemAction::Include,
    },
];

pub fn evaluate_child_wave_continuation_item(
    facts: ChildWaveContinuationItemFacts,
) -> ChildWaveContinuationItemAction {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(CHILD_WAVE_CONTINUATION_ITEM_TABLE, |r| {
        m(r.is_zero_turn_dead, facts.is_zero_turn_dead)
            && m(
                r.already_reported_in_prev_wave,
                facts.already_reported_in_prev_wave,
            )
            && m(
                r.delivery_consumed_by_parent,
                facts.delivery_consumed_by_parent,
            )
    })
    .expect("CHILD_WAVE_CONTINUATION_ITEM_TABLE rules must be disjoint")
    .expect("CHILD_WAVE_CONTINUATION_ITEM_TABLE must be exhaustive")
    .action
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchdogOrphanChildPruneAction {
    Keep,
    SuppressOrphanAlerts,
    PruneOrphanChild,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchdogOrphanChildPruneFacts {
    pub is_child_task: bool,
    pub parent_missing_or_archived: bool,
    pub parent_is_terminal_or_closed: bool,
    pub child_is_unsettled_execution: bool,
    pub child_is_zero_turn_prespawned_dead: bool,
    pub is_stale_past_grace: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchdogOrphanChildPruneRule {
    pub is_child_task: Option<bool>,
    pub parent_missing_or_archived: Option<bool>,
    pub parent_is_terminal_or_closed: Option<bool>,
    pub child_is_unsettled_execution: Option<bool>,
    pub child_is_zero_turn_prespawned_dead: Option<bool>,
    pub is_stale_past_grace: Option<bool>,
    pub action: WatchdogOrphanChildPruneAction,
}

// @table:decisions object=WatchdogOrphanChildPrune module=stall-watchdog
pub const WATCHDOG_ORPHAN_CHILD_PRUNE_TABLE: &[WatchdogOrphanChildPruneRule] = &[
    WatchdogOrphanChildPruneRule {
        is_child_task: Some(true),
        parent_missing_or_archived: None,
        parent_is_terminal_or_closed: None,
        child_is_unsettled_execution: None,
        child_is_zero_turn_prespawned_dead: Some(true),
        is_stale_past_grace: None,
        action: WatchdogOrphanChildPruneAction::PruneOrphanChild,
    },
    WatchdogOrphanChildPruneRule {
        is_child_task: Some(true),
        parent_missing_or_archived: Some(true),
        parent_is_terminal_or_closed: None,
        child_is_unsettled_execution: None,
        child_is_zero_turn_prespawned_dead: Some(false),
        is_stale_past_grace: None,
        action: WatchdogOrphanChildPruneAction::PruneOrphanChild,
    },
    WatchdogOrphanChildPruneRule {
        is_child_task: Some(true),
        parent_missing_or_archived: Some(false),
        parent_is_terminal_or_closed: Some(true),
        child_is_unsettled_execution: Some(true),
        child_is_zero_turn_prespawned_dead: Some(false),
        is_stale_past_grace: Some(true),
        action: WatchdogOrphanChildPruneAction::PruneOrphanChild,
    },
    WatchdogOrphanChildPruneRule {
        is_child_task: Some(true),
        parent_missing_or_archived: Some(false),
        parent_is_terminal_or_closed: Some(true),
        child_is_unsettled_execution: Some(true),
        child_is_zero_turn_prespawned_dead: Some(false),
        is_stale_past_grace: Some(false),
        action: WatchdogOrphanChildPruneAction::SuppressOrphanAlerts,
    },
];

pub fn evaluate_watchdog_orphan_child_prune(
    facts: WatchdogOrphanChildPruneFacts,
) -> WatchdogOrphanChildPruneAction {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(WATCHDOG_ORPHAN_CHILD_PRUNE_TABLE, |r| {
        m(r.is_child_task, facts.is_child_task)
            && m(
                r.parent_missing_or_archived,
                facts.parent_missing_or_archived,
            )
            && m(
                r.parent_is_terminal_or_closed,
                facts.parent_is_terminal_or_closed,
            )
            && m(
                r.child_is_unsettled_execution,
                facts.child_is_unsettled_execution,
            )
            && m(
                r.child_is_zero_turn_prespawned_dead,
                facts.child_is_zero_turn_prespawned_dead,
            )
            && m(r.is_stale_past_grace, facts.is_stale_past_grace)
    })
    .expect("WATCHDOG_ORPHAN_CHILD_PRUNE_TABLE rules must be disjoint")
    .map(|r| r.action)
    .unwrap_or(WatchdogOrphanChildPruneAction::Keep)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewWakeupCandidateAction {
    Skip,
    WakeDirectExplicitOwner,
    HandoffAndWakeFallbackExplicitHub,
    EscalateToCeo,
    ConvergeFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewWakeupCandidateFacts {
    pub eligible_orphan_review_status: bool,
    pub parent_cannot_wake: bool,
    pub in_active_or_queue: bool,
    pub has_live_children: bool,
    pub owner_is_user_facing: bool,
    pub is_top_level_empty_owner: bool,
    pub within_freshness_window: bool,
    pub retry_action: ReviewWakeupRetryAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewWakeupCandidateRule {
    pub eligible_orphan_review_status: Option<bool>,
    pub parent_cannot_wake: Option<bool>,
    pub in_active_or_queue: Option<bool>,
    pub has_live_children: Option<bool>,
    pub owner_is_user_facing: Option<bool>,
    pub is_top_level_empty_owner: Option<bool>,
    pub within_freshness_window: Option<bool>,
    pub retry_action: Option<ReviewWakeupRetryAction>,
    pub action: ReviewWakeupCandidateAction,
}

// @table:decisions object=ReviewWakeupCandidate module=stall-watchdog
pub const REVIEW_WAKEUP_CANDIDATE_TABLE: &[ReviewWakeupCandidateRule] = &[
    ReviewWakeupCandidateRule {
        eligible_orphan_review_status: Some(false),
        parent_cannot_wake: None,
        in_active_or_queue: None,
        has_live_children: None,
        owner_is_user_facing: None,
        is_top_level_empty_owner: None,
        within_freshness_window: None,
        retry_action: None,
        action: ReviewWakeupCandidateAction::Skip,
    },
    ReviewWakeupCandidateRule {
        eligible_orphan_review_status: Some(true),
        parent_cannot_wake: Some(false),
        in_active_or_queue: None,
        has_live_children: None,
        owner_is_user_facing: None,
        is_top_level_empty_owner: None,
        within_freshness_window: None,
        retry_action: None,
        action: ReviewWakeupCandidateAction::Skip,
    },
    ReviewWakeupCandidateRule {
        eligible_orphan_review_status: Some(true),
        parent_cannot_wake: Some(true),
        in_active_or_queue: Some(true),
        has_live_children: None,
        owner_is_user_facing: None,
        is_top_level_empty_owner: None,
        within_freshness_window: None,
        retry_action: None,
        action: ReviewWakeupCandidateAction::Skip,
    },
    ReviewWakeupCandidateRule {
        eligible_orphan_review_status: Some(true),
        parent_cannot_wake: Some(true),
        in_active_or_queue: Some(false),
        has_live_children: Some(true),
        owner_is_user_facing: None,
        is_top_level_empty_owner: None,
        within_freshness_window: None,
        retry_action: None,
        action: ReviewWakeupCandidateAction::Skip,
    },
    ReviewWakeupCandidateRule {
        eligible_orphan_review_status: Some(true),
        parent_cannot_wake: Some(true),
        in_active_or_queue: Some(false),
        has_live_children: Some(false),
        owner_is_user_facing: None,
        is_top_level_empty_owner: None,
        within_freshness_window: Some(false),
        retry_action: None,
        action: ReviewWakeupCandidateAction::ConvergeFailed,
    },
    ReviewWakeupCandidateRule {
        eligible_orphan_review_status: Some(true),
        parent_cannot_wake: Some(true),
        in_active_or_queue: Some(false),
        has_live_children: Some(false),
        owner_is_user_facing: None,
        is_top_level_empty_owner: None,
        within_freshness_window: Some(true),
        retry_action: Some(ReviewWakeupRetryAction::Skip),
        action: ReviewWakeupCandidateAction::Skip,
    },
    ReviewWakeupCandidateRule {
        eligible_orphan_review_status: Some(true),
        parent_cannot_wake: Some(true),
        in_active_or_queue: Some(false),
        has_live_children: Some(false),
        owner_is_user_facing: None,
        is_top_level_empty_owner: None,
        within_freshness_window: Some(true),
        retry_action: Some(ReviewWakeupRetryAction::ConvergeFailed),
        action: ReviewWakeupCandidateAction::ConvergeFailed,
    },
    ReviewWakeupCandidateRule {
        eligible_orphan_review_status: Some(true),
        parent_cannot_wake: Some(true),
        in_active_or_queue: Some(false),
        has_live_children: Some(false),
        owner_is_user_facing: None,
        is_top_level_empty_owner: None,
        within_freshness_window: Some(true),
        retry_action: Some(ReviewWakeupRetryAction::EscalateToCeo),
        action: ReviewWakeupCandidateAction::EscalateToCeo,
    },
    ReviewWakeupCandidateRule {
        eligible_orphan_review_status: Some(true),
        parent_cannot_wake: Some(true),
        in_active_or_queue: Some(false),
        has_live_children: Some(false),
        owner_is_user_facing: Some(true),
        is_top_level_empty_owner: None,
        within_freshness_window: Some(true),
        retry_action: Some(ReviewWakeupRetryAction::DeliverToOwner),
        action: ReviewWakeupCandidateAction::WakeDirectExplicitOwner,
    },
    ReviewWakeupCandidateRule {
        eligible_orphan_review_status: Some(true),
        parent_cannot_wake: Some(true),
        in_active_or_queue: Some(false),
        has_live_children: Some(false),
        owner_is_user_facing: Some(false),
        is_top_level_empty_owner: None,
        within_freshness_window: Some(true),
        retry_action: Some(ReviewWakeupRetryAction::DeliverToOwner),
        action: ReviewWakeupCandidateAction::HandoffAndWakeFallbackExplicitHub,
    },
];

pub fn evaluate_review_wakeup_candidate(
    facts: ReviewWakeupCandidateFacts,
) -> ReviewWakeupCandidateAction {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let ma = |opt: Option<ReviewWakeupRetryAction>, actual: ReviewWakeupRetryAction| {
        opt.is_none_or(|v| v == actual)
    };
    appsdk_table_engine::find_rule(REVIEW_WAKEUP_CANDIDATE_TABLE, |r| {
        m(
            r.eligible_orphan_review_status,
            facts.eligible_orphan_review_status,
        ) && m(r.parent_cannot_wake, facts.parent_cannot_wake)
            && m(r.in_active_or_queue, facts.in_active_or_queue)
            && m(r.has_live_children, facts.has_live_children)
            && m(r.owner_is_user_facing, facts.owner_is_user_facing)
            && m(r.is_top_level_empty_owner, facts.is_top_level_empty_owner)
            && m(r.within_freshness_window, facts.within_freshness_window)
            && ma(r.retry_action, facts.retry_action)
    })
    .expect("REVIEW_WAKEUP_CANDIDATE_TABLE rules must be disjoint")
    .expect("REVIEW_WAKEUP_CANDIDATE_TABLE must be exhaustive")
    .action
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewWakeupAttemptBucket {
    Zero,
    MidRetry,
    FinalRetry,
    Exhausted,
}

impl ReviewWakeupAttemptBucket {
    pub fn from_attempt_count(attempt_count: u32) -> Self {
        let final_retry = MAX_REVIEW_WAKEUP_ATTEMPTS.saturating_sub(1);
        if attempt_count == 0 {
            Self::Zero
        } else if attempt_count < final_retry {
            Self::MidRetry
        } else if attempt_count == final_retry {
            Self::FinalRetry
        } else {
            Self::Exhausted
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewWakeupRetryAction {
    Skip,
    DeliverToOwner,
    EscalateToCeo,
    ConvergeFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewWakeupRetryFacts {
    pub target_owner_is_busy: bool,
    pub target_owner_waits_for_human: bool,
    pub target_owner_is_ceo: bool,
    pub attempt_count: u32,
    pub cooldown_elapsed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewWakeupRetryRule {
    pub target_owner_is_busy: Option<bool>,
    pub target_owner_waits_for_human: Option<bool>,
    pub target_owner_is_ceo: Option<bool>,
    pub attempt_bucket: Option<ReviewWakeupAttemptBucket>,
    pub cooldown_elapsed: Option<bool>,
    pub action: ReviewWakeupRetryAction,
}

/// @table:decisions object=ReviewWakeupRetryPolicy module=stall-watchdog
/// Disjoint 10-row (64-cell exhaustive) policy for unsettled `ReadyForReview` wakeups:
///   busy/human-waiting -> Skip (never consume retry attempts);
///   Zero / MidRetry / FinalRetry -> DeliverToOwner (cooldown-gated after attempt 0;
///     single-project RFR NEVER bypasses the owning Explicit Agent to escalate to global:ceo);
///   Exhausted -> ConvergeFailed after cooldown (never Skip forever).
pub const REVIEW_WAKEUP_RETRY_POLICY_TABLE: &[ReviewWakeupRetryRule] = &[
    ReviewWakeupRetryRule {
        target_owner_is_busy: Some(true),
        target_owner_waits_for_human: None,
        target_owner_is_ceo: None,
        attempt_bucket: None,
        cooldown_elapsed: None,
        action: ReviewWakeupRetryAction::Skip,
    },
    ReviewWakeupRetryRule {
        target_owner_is_busy: Some(false),
        target_owner_waits_for_human: Some(true),
        target_owner_is_ceo: None,
        attempt_bucket: None,
        cooldown_elapsed: None,
        action: ReviewWakeupRetryAction::Skip,
    },
    ReviewWakeupRetryRule {
        target_owner_is_busy: Some(false),
        target_owner_waits_for_human: Some(false),
        target_owner_is_ceo: None,
        attempt_bucket: Some(ReviewWakeupAttemptBucket::Zero),
        cooldown_elapsed: None,
        action: ReviewWakeupRetryAction::DeliverToOwner,
    },
    ReviewWakeupRetryRule {
        target_owner_is_busy: Some(false),
        target_owner_waits_for_human: Some(false),
        target_owner_is_ceo: None,
        attempt_bucket: Some(ReviewWakeupAttemptBucket::MidRetry),
        cooldown_elapsed: Some(true),
        action: ReviewWakeupRetryAction::DeliverToOwner,
    },
    ReviewWakeupRetryRule {
        target_owner_is_busy: Some(false),
        target_owner_waits_for_human: Some(false),
        target_owner_is_ceo: None,
        attempt_bucket: Some(ReviewWakeupAttemptBucket::MidRetry),
        cooldown_elapsed: Some(false),
        action: ReviewWakeupRetryAction::Skip,
    },
    ReviewWakeupRetryRule {
        target_owner_is_busy: Some(false),
        target_owner_waits_for_human: Some(false),
        target_owner_is_ceo: Some(false),
        attempt_bucket: Some(ReviewWakeupAttemptBucket::FinalRetry),
        cooldown_elapsed: Some(true),
        action: ReviewWakeupRetryAction::DeliverToOwner,
    },
    ReviewWakeupRetryRule {
        target_owner_is_busy: Some(false),
        target_owner_waits_for_human: Some(false),
        target_owner_is_ceo: Some(true),
        attempt_bucket: Some(ReviewWakeupAttemptBucket::FinalRetry),
        cooldown_elapsed: Some(true),
        action: ReviewWakeupRetryAction::DeliverToOwner,
    },
    ReviewWakeupRetryRule {
        target_owner_is_busy: Some(false),
        target_owner_waits_for_human: Some(false),
        target_owner_is_ceo: None,
        attempt_bucket: Some(ReviewWakeupAttemptBucket::FinalRetry),
        cooldown_elapsed: Some(false),
        action: ReviewWakeupRetryAction::Skip,
    },
    ReviewWakeupRetryRule {
        target_owner_is_busy: Some(false),
        target_owner_waits_for_human: Some(false),
        target_owner_is_ceo: None,
        attempt_bucket: Some(ReviewWakeupAttemptBucket::Exhausted),
        cooldown_elapsed: Some(true),
        action: ReviewWakeupRetryAction::ConvergeFailed,
    },
    ReviewWakeupRetryRule {
        target_owner_is_busy: Some(false),
        target_owner_waits_for_human: Some(false),
        target_owner_is_ceo: None,
        attempt_bucket: Some(ReviewWakeupAttemptBucket::Exhausted),
        cooldown_elapsed: Some(false),
        action: ReviewWakeupRetryAction::Skip,
    },
];

pub fn parse_review_wakeup_marker(raw: Option<&str>) -> (u32, i64) {
    let Some(s) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
        return (0, 0);
    };
    if s == "woken" {
        return (1, 0);
    }
    if let Some(rest) = s.strip_prefix("woken:") {
        let mut parts = rest.splitn(2, ':');
        let attempt = parts
            .next()
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(1);
        let ts = parts
            .next()
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        return (attempt, ts);
    }
    (1, 0)
}

pub fn format_review_wakeup_marker(attempt: u32, now_epoch_secs: i64) -> String {
    format!("woken:{attempt}:{now_epoch_secs}")
}

pub fn evaluate_review_wakeup_retry_policy(facts: ReviewWakeupRetryFacts) -> ReviewWakeupRetryAction {
    let attempt_bucket = ReviewWakeupAttemptBucket::from_attempt_count(facts.attempt_count);
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let mb = |opt: Option<ReviewWakeupAttemptBucket>, actual: ReviewWakeupAttemptBucket| {
        opt.is_none_or(|v| v == actual)
    };
    appsdk_table_engine::find_rule(REVIEW_WAKEUP_RETRY_POLICY_TABLE, |r| {
        m(r.target_owner_is_busy, facts.target_owner_is_busy)
            && m(r.target_owner_waits_for_human, facts.target_owner_waits_for_human)
            && m(r.target_owner_is_ceo, facts.target_owner_is_ceo)
            && mb(r.attempt_bucket, attempt_bucket)
            && m(r.cooldown_elapsed, facts.cooldown_elapsed)
    })
    .expect("REVIEW_WAKEUP_RETRY_POLICY_TABLE rules must be disjoint")
    .expect("REVIEW_WAKEUP_RETRY_POLICY_TABLE must be exhaustive")
    .action
}

// ---------------------------------------------------------------------------
// 5. Scoped Review Owner Human-Wait Guard & Boot Wakeup Hydration Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewOwnerHumanWaitRelation {
    BlocksReviewWakeup,
    UnrelatedDoesNotBlock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewOwnerHumanWaitScopeFacts {
    pub is_same_task_or_lineage: bool,
    pub is_same_ticket: bool,
    pub is_owner_shared_main_session: bool,
    pub human_wait_created_at_or_after_review: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewOwnerHumanWaitScopeRule {
    pub is_same_task_or_lineage: Option<bool>,
    pub is_same_ticket: Option<bool>,
    pub is_owner_shared_main_session: Option<bool>,
    pub human_wait_created_at_or_after_review: Option<bool>,
    pub relation: ReviewOwnerHumanWaitRelation,
}

// @table:decisions object=ReviewOwnerHumanWaitScope module=stall-watchdog
pub const REVIEW_OWNER_HUMAN_WAIT_SCOPE_TABLE: &[ReviewOwnerHumanWaitScopeRule] = &[
    ReviewOwnerHumanWaitScopeRule {
        is_same_task_or_lineage: Some(true),
        is_same_ticket: None,
        is_owner_shared_main_session: None,
        human_wait_created_at_or_after_review: None,
        relation: ReviewOwnerHumanWaitRelation::BlocksReviewWakeup,
    },
    ReviewOwnerHumanWaitScopeRule {
        is_same_task_or_lineage: Some(false),
        is_same_ticket: Some(true),
        is_owner_shared_main_session: None,
        human_wait_created_at_or_after_review: None,
        relation: ReviewOwnerHumanWaitRelation::BlocksReviewWakeup,
    },
    ReviewOwnerHumanWaitScopeRule {
        is_same_task_or_lineage: Some(false),
        is_same_ticket: Some(false),
        is_owner_shared_main_session: Some(true),
        human_wait_created_at_or_after_review: Some(true),
        relation: ReviewOwnerHumanWaitRelation::BlocksReviewWakeup,
    },
    ReviewOwnerHumanWaitScopeRule {
        is_same_task_or_lineage: Some(false),
        is_same_ticket: Some(false),
        is_owner_shared_main_session: Some(false),
        human_wait_created_at_or_after_review: None,
        relation: ReviewOwnerHumanWaitRelation::UnrelatedDoesNotBlock,
    },
    ReviewOwnerHumanWaitScopeRule {
        is_same_task_or_lineage: Some(false),
        is_same_ticket: Some(false),
        is_owner_shared_main_session: Some(true),
        human_wait_created_at_or_after_review: Some(false),
        relation: ReviewOwnerHumanWaitRelation::UnrelatedDoesNotBlock,
    },
];

pub fn evaluate_review_owner_human_wait_scope(
    facts: ReviewOwnerHumanWaitScopeFacts,
) -> ReviewOwnerHumanWaitRelation {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(REVIEW_OWNER_HUMAN_WAIT_SCOPE_TABLE, |r| {
        m(r.is_same_task_or_lineage, facts.is_same_task_or_lineage)
            && m(r.is_same_ticket, facts.is_same_ticket)
            && m(r.is_owner_shared_main_session, facts.is_owner_shared_main_session)
            && m(
                r.human_wait_created_at_or_after_review,
                facts.human_wait_created_at_or_after_review,
            )
    })
    .expect("REVIEW_OWNER_HUMAN_WAIT_SCOPE_TABLE rules must be disjoint")
    .expect("REVIEW_OWNER_HUMAN_WAIT_SCOPE_TABLE must be exhaustive")
    .relation
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BootReviewWakeupHydrationAction {
    KeepMaxAttemptMarker,
    SeedFromJournalMarker,
    SeedFromPersistedMarker,
    ClearOrNone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootReviewWakeupHydrationFacts {
    pub is_unsettled_review: bool,
    pub has_persisted_marker: bool,
    pub has_journal_marker: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BootReviewWakeupHydrationRule {
    pub is_unsettled_review: Option<bool>,
    pub has_persisted_marker: Option<bool>,
    pub has_journal_marker: Option<bool>,
    pub action: BootReviewWakeupHydrationAction,
}

// @table:decisions object=BootReviewWakeupHydration module=stall-watchdog
pub const BOOT_REVIEW_WAKEUP_HYDRATION_TABLE: &[BootReviewWakeupHydrationRule] = &[
    BootReviewWakeupHydrationRule {
        is_unsettled_review: Some(true),
        has_persisted_marker: Some(true),
        has_journal_marker: Some(true),
        action: BootReviewWakeupHydrationAction::KeepMaxAttemptMarker,
    },
    BootReviewWakeupHydrationRule {
        is_unsettled_review: Some(true),
        has_persisted_marker: Some(false),
        has_journal_marker: Some(true),
        action: BootReviewWakeupHydrationAction::SeedFromJournalMarker,
    },
    BootReviewWakeupHydrationRule {
        is_unsettled_review: Some(true),
        has_persisted_marker: Some(true),
        has_journal_marker: Some(false),
        action: BootReviewWakeupHydrationAction::SeedFromPersistedMarker,
    },
    BootReviewWakeupHydrationRule {
        is_unsettled_review: Some(true),
        has_persisted_marker: Some(false),
        has_journal_marker: Some(false),
        action: BootReviewWakeupHydrationAction::ClearOrNone,
    },
    BootReviewWakeupHydrationRule {
        is_unsettled_review: Some(false),
        has_persisted_marker: None,
        has_journal_marker: Some(true),
        action: BootReviewWakeupHydrationAction::SeedFromJournalMarker,
    },
    BootReviewWakeupHydrationRule {
        is_unsettled_review: Some(false),
        has_persisted_marker: Some(true),
        has_journal_marker: Some(false),
        action: BootReviewWakeupHydrationAction::SeedFromPersistedMarker,
    },
    BootReviewWakeupHydrationRule {
        is_unsettled_review: Some(false),
        has_persisted_marker: Some(false),
        has_journal_marker: Some(false),
        action: BootReviewWakeupHydrationAction::ClearOrNone,
    },
];

pub fn evaluate_boot_review_wakeup_hydration(
    facts: BootReviewWakeupHydrationFacts,
) -> BootReviewWakeupHydrationAction {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(BOOT_REVIEW_WAKEUP_HYDRATION_TABLE, |r| {
        m(r.is_unsettled_review, facts.is_unsettled_review)
            && m(r.has_persisted_marker, facts.has_persisted_marker)
            && m(r.has_journal_marker, facts.has_journal_marker)
    })
    .expect("BOOT_REVIEW_WAKEUP_HYDRATION_TABLE rules must be disjoint")
    .expect("BOOT_REVIEW_WAKEUP_HYDRATION_TABLE must be exhaustive")
    .action
}

pub fn merge_review_wakeup_markers(a: &str, b: &str) -> String {
    let (attempt_a, ts_a) = parse_review_wakeup_marker(Some(a));
    let (attempt_b, ts_b) = parse_review_wakeup_marker(Some(b));
    let (attempt, ts) = if (attempt_a, ts_a) >= (attempt_b, ts_b) {
        (attempt_a, ts_a)
    } else {
        (attempt_b, ts_b)
    };
    format_review_wakeup_marker(attempt, ts)
}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn zombie_coord_table_drives_owner_wake_human_timeout_ceo_and_timeout_convergence() {
        let human = ZombieCoordFacts {
            requires_human: true,
            human_wait_ceo_timeout_eligible: false,
            human_wait_ceo_second_timeout_eligible: false,
            has_live_adjudication: false,
            prev_attempts: 0,
            cooldown_elapsed: true,
        };
        assert_eq!(evaluate_zombie_coord_step(&human).1, ZombieCoordOp::Noop);

        let human_timeout = ZombieCoordFacts {
            requires_human: true,
            human_wait_ceo_timeout_eligible: true,
            human_wait_ceo_second_timeout_eligible: false,
            has_live_adjudication: false,
            prev_attempts: 0,
            cooldown_elapsed: true,
        };
        assert_eq!(
            evaluate_zombie_coord_step(&human_timeout).1,
            ZombieCoordOp::EscalateHumanTimeoutToCeo
        );

        let human_second_timeout = ZombieCoordFacts {
            requires_human: true,
            human_wait_ceo_timeout_eligible: false,
            human_wait_ceo_second_timeout_eligible: true,
            has_live_adjudication: false,
            prev_attempts: 0,
            cooldown_elapsed: true,
        };
        assert_eq!(
            evaluate_zombie_coord_step(&human_second_timeout).1,
            ZombieCoordOp::EscalateHumanSecondTimeoutToCeo
        );

        let first = ZombieCoordFacts::internal_blocked(false, 0, true);
        assert_eq!(evaluate_zombie_coord_step(&first).1, ZombieCoordOp::WakeOwner);

        let cooling = ZombieCoordFacts::internal_blocked(false, 1, false);
        assert_eq!(evaluate_zombie_coord_step(&cooling).1, ZombieCoordOp::Noop);

        let second = ZombieCoordFacts::internal_blocked(false, 1, true);
        assert_eq!(evaluate_zombie_coord_step(&second).1, ZombieCoordOp::WakeOwner);

        let exhausted = ZombieCoordFacts::internal_blocked(false, 2, true);
        assert_eq!(
            evaluate_zombie_coord_step(&exhausted).1,
            ZombieCoordOp::ConvergeFailed
        );
    }

    #[test]
    fn stall_candidate_eligibility_table_protects_delegated_parents_from_collateral_self_wake() {
        for has_inflight_delegations in [false, true] {
            for is_active_turn_in_memory in [false, true] {
                for callchain_stalled_leaf_is_self in [false, true] {
                    let facts = StallCandidateFacts {
                        has_inflight_delegations,
                        is_active_turn_in_memory,
                        callchain_stalled_leaf_is_self,
                    };
                    let actual = evaluate_stall_candidate_eligibility(facts);
                    let expected = if !has_inflight_delegations
                        || (is_active_turn_in_memory && callchain_stalled_leaf_is_self)
                    {
                        StallCandidateDisposition::EvaluateLeafStall
                    } else {
                        StallCandidateDisposition::SkipDelegatedStandby
                    };
                    assert_eq!(actual, expected, "mismatch for {facts:?}");
                }
            }
        }
    }

    #[test]
    fn anomaly_and_zombie_decision_tables_cover_all_combinations_deterministically() {
        assert_eq!(
            evaluate_orphan_live_pool_anomaly(OrphanLivePoolFacts {
                archived: false,
                is_stage_closed: false,
                is_orphan_live_candidate: true,
                in_active_or_queue: false,
                already_notified: false,
                has_distinct_creator: true,
            }),
            OrphanLivePoolAction::NotifyHolderAndCreator
        );
        assert_eq!(
            evaluate_child_wave_settlement(ChildWaveSettlementFacts {
                parent_eligible: true,
                all_children_settled: true,
                within_freshness_window: true,
                has_newly_settled_children: true,
                wave_already_woken: false,
                parent_in_active: true,
                parent_in_queue: false,
            }),
            ChildWaveSettlementAction::ScheduleActivePendingRequeue
        );
        assert_eq!(
            evaluate_child_wave_settlement(ChildWaveSettlementFacts {
                parent_eligible: true,
                all_children_settled: true,
                within_freshness_window: true,
                has_newly_settled_children: true,
                wave_already_woken: false,
                parent_in_active: false,
                parent_in_queue: false,
            }),
            ChildWaveSettlementAction::WakeAndEnqueueParent
        );
        assert_eq!(
            evaluate_review_wakeup_candidate(ReviewWakeupCandidateFacts {
                eligible_orphan_review_status: true,
                parent_cannot_wake: true,
                in_active_or_queue: false,
                has_live_children: false,
                owner_is_user_facing: false,
                is_top_level_empty_owner: false,
                within_freshness_window: true,
                retry_action: ReviewWakeupRetryAction::DeliverToOwner,
            }),
            ReviewWakeupCandidateAction::HandoffAndWakeFallbackExplicitHub
        );
        assert_eq!(
            evaluate_zombie_non_blocked_recovery(ZombieNonBlockedFacts {
                is_ready_for_review: false,
                is_queued: true,
                has_live_children: false,
                already_deduped: false,
                has_alive_parent: false,
                has_failed_deps: false,
                in_queue: false,
            }),
            ZombieNonBlockedAction::ReEnqueueDroppedQueuedTask
        );
    }

    #[test]
    fn stall_watchdog_step_preserves_clock_skew_zero_window_and_boundary_semantics() {
        // Clock skew (negative idle_secs) stays Active/Noop even when threshold_secs == 0.
        assert_eq!(
            evaluate_stall_watchdog_step(-5, 0, false, false),
            (
                StallWatchdogState::Active,
                StallWatchdogOp::Noop,
                StallWatchdogState::Active,
            )
        );
        assert_eq!(
            evaluate_stall_watchdog_step(-1, 60, false, false),
            (
                StallWatchdogState::Active,
                StallWatchdogOp::Noop,
                StallWatchdogState::Active,
            )
        );
        // Zero threshold expires immediately when idle_secs >= 0.
        assert_eq!(
            evaluate_stall_watchdog_step(0, 0, false, false),
            (
                StallWatchdogState::Stalled,
                StallWatchdogOp::RestartOnce,
                StallWatchdogState::Stalled,
            )
        );
        // Below vs exact threshold boundary.
        assert_eq!(
            evaluate_stall_watchdog_step(59, 60, false, false),
            (
                StallWatchdogState::Active,
                StallWatchdogOp::Noop,
                StallWatchdogState::Active,
            )
        );
        assert_eq!(
            evaluate_stall_watchdog_step(60, 60, false, false),
            (
                StallWatchdogState::Stalled,
                StallWatchdogOp::RestartOnce,
                StallWatchdogState::Stalled,
            )
        );
    }

    #[test]
    fn execution_activity_event_table_tracks_live_execution_without_relaxing_stall_progress() {
        for ev in [
            "model.request",
            "tool.call",
            "tool.result",
            "task.retry",
            "provider.failover",
        ] {
            assert!(
                is_execution_activity_event(ev),
                "{ev} must count as live execution activity"
            );
        }
        assert!(!is_execution_activity_event("task.stalled"));
        assert!(!is_stall_progress_event("task.retry", None));
        assert!(!is_stall_progress_event("tool.result", Some(false)));
    }
}
