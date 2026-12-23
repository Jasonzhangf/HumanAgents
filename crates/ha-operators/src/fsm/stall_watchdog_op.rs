//! Pure Table-Driven FSM & Decision Operators for active stall detection and boot wakeup hydration.

use serde::{Deserialize, Serialize};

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
// 2. Scoped Review Owner Human-Wait Guard & Boot Wakeup Hydration Tables
// ---------------------------------------------------------------------------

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
    fn retained_stall_and_boot_hydration_tables_drive_expected_decisions() {
        assert_eq!(
            evaluate_stall_watchdog_step(0, 60, false, false).1,
            StallWatchdogOp::Noop
        );
        assert_eq!(
            evaluate_stall_watchdog_step(120, 60, false, false).1,
            StallWatchdogOp::RestartOnce
        );
        assert!(is_stall_progress_event("tool.result", Some(true)));
        assert!(!is_stall_progress_event("tool.result", Some(false)));
        assert!(is_execution_activity_event("model.request"));
        assert_eq!(
            evaluate_boot_review_wakeup_hydration(BootReviewWakeupHydrationFacts {
                is_unsettled_review: true,
                has_persisted_marker: false,
                has_journal_marker: true,
            }),
            BootReviewWakeupHydrationAction::SeedFromJournalMarker
        );
        assert_eq!(
            merge_review_wakeup_markers("woken:1:10", "woken:2:5"),
            "woken:2:5"
        );
    }
}
