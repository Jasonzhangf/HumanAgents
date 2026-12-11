//! Pure Table-Driven FSM Operators for Stall Watchdog (`detect_stalled_active_tasks`)
//! and Zombie Internal Coordination Recovery (`detect_zombie_lifecycle_tasks`).
//!
//! Strict separation:
//! 1. State classification (`classify_stall_watchdog_state` / `classify_zombie_coord_state`)
//! 2. Declarative static transition tables (`STALL_WATCHDOG_TRANSITIONS` / `ZOMBIE_COORD_TRANSITIONS`)
//! 3. Transition evaluation strictly via `table_engine` (zero IO, fail-closed).

use super::table_engine::{table_enabled_operations, table_evaluate_transition, TransitionRule};
use super::EnabledOp;
use serde::{Deserialize, Serialize};

pub const STALL_MAX_SELF_WAKES: u32 = 2;
pub const ZOMBIE_COORD_MAX_WAKES: u32 = 2;

// ---------------------------------------------------------------------------
// 1. Active Running Task Stall Watchdog FSM
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StallWatchdogState {
    ActiveHealthy,
    StalledRetryable,
    StalledExhausted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StallWatchdogOp {
    Noop,
    SelfWake,
    AbortAndEscalate,
}

const ALL_STALL_WATCHDOG_OPS: &[StallWatchdogOp] = &[
    StallWatchdogOp::Noop,
    StallWatchdogOp::SelfWake,
    StallWatchdogOp::AbortAndEscalate,
];

// @table:transitions object=Stall module=stall-watchdog initial=ActiveHealthy,StalledRetryable,StalledExhausted terminal=ActiveHealthy,StalledExhausted
const STALL_WATCHDOG_TRANSITIONS: &[TransitionRule<StallWatchdogState, StallWatchdogOp>] = &[
    TransitionRule::new(
        StallWatchdogState::ActiveHealthy,
        StallWatchdogOp::Noop,
        StallWatchdogState::ActiveHealthy,
    ),
    TransitionRule::new(
        StallWatchdogState::StalledRetryable,
        StallWatchdogOp::SelfWake,
        StallWatchdogState::ActiveHealthy,
    ),
    TransitionRule::new(
        StallWatchdogState::StalledExhausted,
        StallWatchdogOp::AbortAndEscalate,
        StallWatchdogState::StalledExhausted,
    ),
];

// @table:decisions object=StallWatchdog module=stall-watchdog
const STALL_WATCHDOG_DISPATCH_TABLE: &[(StallWatchdogState, StallWatchdogOp)] = &[
    (StallWatchdogState::ActiveHealthy, StallWatchdogOp::Noop),
    (StallWatchdogState::StalledRetryable, StallWatchdogOp::SelfWake),
    (StallWatchdogState::StalledExhausted, StallWatchdogOp::AbortAndEscalate),
];

fn stall_watchdog_deny_reason(state: StallWatchdogState, op: StallWatchdogOp) -> &'static str {
    match (state, op) {
        (StallWatchdogState::ActiveHealthy, _) => "任务未超过停滞阈值，无需自愈唤醒或中止",
        (StallWatchdogState::StalledRetryable, StallWatchdogOp::AbortAndEscalate) => {
            "自愈唤醒次数尚未耗尽，必须优先执行 SelfWake"
        }
        (StallWatchdogState::StalledExhausted, StallWatchdogOp::SelfWake) => {
            "连续自愈唤醒已达上限，必须执行 AbortAndEscalate 熔断"
        }
        _ => "当前停滞看门狗状态不允许该操作",
    }
}

pub fn classify_stall_watchdog_state(
    idle_secs: i64,
    threshold_secs: u64,
    next_attempt: u32,
) -> StallWatchdogState {
    if idle_secs < threshold_secs as i64 {
        StallWatchdogState::ActiveHealthy
    } else if next_attempt <= STALL_MAX_SELF_WAKES {
        StallWatchdogState::StalledRetryable
    } else {
        StallWatchdogState::StalledExhausted
    }
}

pub fn enabled_stall_watchdog_ops(state: StallWatchdogState) -> Vec<EnabledOp<StallWatchdogOp>> {
    table_enabled_operations(
        state,
        ALL_STALL_WATCHDOG_OPS,
        STALL_WATCHDOG_TRANSITIONS,
        stall_watchdog_deny_reason,
    )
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
    STALL_CANDIDATE_ELIGIBILITY_TABLE
        .iter()
        .find(|r| {
            r.has_inflight_delegations
                .map_or(true, |v| v == facts.has_inflight_delegations)
                && r.is_active_turn_in_memory
                    .map_or(true, |v| v == facts.is_active_turn_in_memory)
                && r.callchain_stalled_leaf_is_self
                    .map_or(true, |v| v == facts.callchain_stalled_leaf_is_self)
        })
        .map(|r| r.disposition)
        .unwrap_or(StallCandidateDisposition::EvaluateLeafStall)
}

pub fn evaluate_stall_watchdog_step(
    idle_secs: i64,
    threshold_secs: u64,
    next_attempt: u32,
) -> (StallWatchdogState, StallWatchdogOp, StallWatchdogState) {
    let state = classify_stall_watchdog_state(idle_secs, threshold_secs, next_attempt);
    let op = STALL_WATCHDOG_DISPATCH_TABLE
        .iter()
        .find(|(s, _)| *s == state)
        .map(|(_, op)| *op)
        .unwrap_or(StallWatchdogOp::Noop);
    let next = table_evaluate_transition(
        state,
        op,
        STALL_WATCHDOG_TRANSITIONS,
        stall_watchdog_deny_reason,
    )
    .unwrap_or(state);
    (state, op, next)
}

// ---------------------------------------------------------------------------
// 2. Zombie Internal Blocked Coordination Watchdog FSM
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZombieCoordState {
    FreshOrHumanWait,
    CooldownActive,
    ReadyWakeOwner,
    ReadyEscalateCeo,
    ExhaustedTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZombieCoordOp {
    Noop,
    WakeOwner,
    EscalateCeo,
    ConvergeFailed,
}

#[derive(Debug, Clone, Copy)]
pub struct ZombieCoordFacts {
    pub requires_human: bool,
    pub has_live_adjudication: bool,
    pub prev_attempts: u32,
    pub cooldown_elapsed: bool,
}

const ALL_ZOMBIE_COORD_OPS: &[ZombieCoordOp] = &[
    ZombieCoordOp::Noop,
    ZombieCoordOp::WakeOwner,
    ZombieCoordOp::EscalateCeo,
    ZombieCoordOp::ConvergeFailed,
];

// @table:transitions object=ZombieCoord module=stall-watchdog initial=FreshOrHumanWait,CooldownActive,ReadyWakeOwner,ReadyEscalateCeo,ExhaustedTimeout terminal=FreshOrHumanWait,CooldownActive,ExhaustedTimeout
const ZOMBIE_COORD_TRANSITIONS: &[TransitionRule<ZombieCoordState, ZombieCoordOp>] = &[
    TransitionRule::new(
        ZombieCoordState::FreshOrHumanWait,
        ZombieCoordOp::Noop,
        ZombieCoordState::FreshOrHumanWait,
    ),
    TransitionRule::new(
        ZombieCoordState::CooldownActive,
        ZombieCoordOp::Noop,
        ZombieCoordState::CooldownActive,
    ),
    TransitionRule::new(
        ZombieCoordState::ReadyWakeOwner,
        ZombieCoordOp::WakeOwner,
        ZombieCoordState::CooldownActive,
    ),
    TransitionRule::new(
        ZombieCoordState::ReadyEscalateCeo,
        ZombieCoordOp::EscalateCeo,
        ZombieCoordState::CooldownActive,
    ),
    TransitionRule::new(
        ZombieCoordState::ExhaustedTimeout,
        ZombieCoordOp::ConvergeFailed,
        ZombieCoordState::ExhaustedTimeout,
    ),
];

// @table:decisions object=ZombieCoord module=stall-watchdog
const ZOMBIE_COORD_DISPATCH_TABLE: &[(ZombieCoordState, ZombieCoordOp)] = &[
    (ZombieCoordState::FreshOrHumanWait, ZombieCoordOp::Noop),
    (ZombieCoordState::CooldownActive, ZombieCoordOp::Noop),
    (ZombieCoordState::ReadyWakeOwner, ZombieCoordOp::WakeOwner),
    (ZombieCoordState::ReadyEscalateCeo, ZombieCoordOp::EscalateCeo),
    (ZombieCoordState::ExhaustedTimeout, ZombieCoordOp::ConvergeFailed),
];

fn zombie_coord_deny_reason(state: ZombieCoordState, op: ZombieCoordOp) -> &'static str {
    match (state, op) {
        (ZombieCoordState::FreshOrHumanWait, _) => "任务正在等待人类确认或已有在途裁决，禁止自动介入",
        (ZombieCoordState::CooldownActive, _) => "尚在协调唤醒冷却窗口内，禁止重复唤醒",
        (ZombieCoordState::ExhaustedTimeout, _) => "协调唤醒已耗尽，仅允许 ConvergeFailed 终态收敛",
        _ => "当前内部协调状态不允许该操作",
    }
}

pub fn classify_zombie_coord_state(facts: &ZombieCoordFacts) -> ZombieCoordState {
    if facts.requires_human || facts.has_live_adjudication {
        return ZombieCoordState::FreshOrHumanWait;
    }
    if facts.prev_attempts > 0 && !facts.cooldown_elapsed {
        return ZombieCoordState::CooldownActive;
    }
    if facts.prev_attempts >= ZOMBIE_COORD_MAX_WAKES {
        ZombieCoordState::ExhaustedTimeout
    } else if facts.prev_attempts == 0 {
        ZombieCoordState::ReadyWakeOwner
    } else {
        ZombieCoordState::ReadyEscalateCeo
    }
}

pub fn enabled_zombie_coord_ops(state: ZombieCoordState) -> Vec<EnabledOp<ZombieCoordOp>> {
    table_enabled_operations(
        state,
        ALL_ZOMBIE_COORD_OPS,
        ZOMBIE_COORD_TRANSITIONS,
        zombie_coord_deny_reason,
    )
}

pub fn evaluate_zombie_coord_step(
    facts: &ZombieCoordFacts,
) -> (ZombieCoordState, ZombieCoordOp, ZombieCoordState) {
    let state = classify_zombie_coord_state(facts);
    let op = ZOMBIE_COORD_DISPATCH_TABLE
        .iter()
        .find(|(s, _)| *s == state)
        .map(|(_, op)| *op)
        .unwrap_or(ZombieCoordOp::Noop);
    let next = table_evaluate_transition(
        state,
        op,
        ZOMBIE_COORD_TRANSITIONS,
        zombie_coord_deny_reason,
    )
    .unwrap_or(state);
    (state, op, next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stall_watchdog_table_drives_self_wake_and_abort_tiers() {
        assert_eq!(
            evaluate_stall_watchdog_step(100, 300, 1),
            (
                StallWatchdogState::ActiveHealthy,
                StallWatchdogOp::Noop,
                StallWatchdogState::ActiveHealthy
            )
        );
        assert_eq!(
            evaluate_stall_watchdog_step(350, 300, 1),
            (
                StallWatchdogState::StalledRetryable,
                StallWatchdogOp::SelfWake,
                StallWatchdogState::ActiveHealthy
            )
        );
        assert_eq!(
            evaluate_stall_watchdog_step(350, 300, 2),
            (
                StallWatchdogState::StalledRetryable,
                StallWatchdogOp::SelfWake,
                StallWatchdogState::ActiveHealthy
            )
        );
        assert_eq!(
            evaluate_stall_watchdog_step(350, 300, 3),
            (
                StallWatchdogState::StalledExhausted,
                StallWatchdogOp::AbortAndEscalate,
                StallWatchdogState::StalledExhausted
            )
        );
        assert!(table_evaluate_transition(
            StallWatchdogState::StalledRetryable,
            StallWatchdogOp::AbortAndEscalate,
            STALL_WATCHDOG_TRANSITIONS,
            stall_watchdog_deny_reason
        )
        .is_err());
    }

    #[test]
    fn zombie_coord_table_drives_owner_wake_ceo_escalation_and_timeout_convergence() {
        let human = ZombieCoordFacts {
            requires_human: true,
            has_live_adjudication: false,
            prev_attempts: 0,
            cooldown_elapsed: true,
        };
        assert_eq!(evaluate_zombie_coord_step(&human).1, ZombieCoordOp::Noop);

        let first = ZombieCoordFacts {
            requires_human: false,
            has_live_adjudication: false,
            prev_attempts: 0,
            cooldown_elapsed: true,
        };
        assert_eq!(evaluate_zombie_coord_step(&first).1, ZombieCoordOp::WakeOwner);

        let cooling = ZombieCoordFacts {
            requires_human: false,
            has_live_adjudication: false,
            prev_attempts: 1,
            cooldown_elapsed: false,
        };
        assert_eq!(evaluate_zombie_coord_step(&cooling).1, ZombieCoordOp::Noop);

        let second = ZombieCoordFacts {
            requires_human: false,
            has_live_adjudication: false,
            prev_attempts: 1,
            cooldown_elapsed: true,
        };
        assert_eq!(evaluate_zombie_coord_step(&second).1, ZombieCoordOp::EscalateCeo);

        let exhausted = ZombieCoordFacts {
            requires_human: false,
            has_live_adjudication: false,
            prev_attempts: 2,
            cooldown_elapsed: true,
        };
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
}
