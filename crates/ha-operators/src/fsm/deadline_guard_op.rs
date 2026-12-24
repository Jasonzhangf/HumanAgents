//! Deterministic deadline policy for bounded fail-fast and explicit escalation.
//!
//! This module deliberately owns only finite, clock-based decisions. It never
//! guesses progress, never re-enqueues stalled work, and never synthesizes a
//! recovery prompt. Runtime shells supply elapsed time facts and execute the
//! single returned action.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeadlineGuardKind {
    ActiveTurn,
    HumanWait,
    ReadyForReview,
    ReadyForReviewParentBusy,
    InternalApprovalWait,
    RootInternalApprovalWait,
    OrphanedWait,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeadlineGuardAction {
    KeepWaiting,
    FailActiveTurnHardTimeout,
    EscalateHumanWaitFirst,
    EscalateHumanWaitSecond,
    FailReadyForReviewTimeout,
    FailInternalApprovalTimeout,
    EscalateInternalApprovalToHuman,
    FailOrphanedWaitTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadlineGuardFacts {
    pub kind: DeadlineGuardKind,
    pub threshold_reached: bool,
    /// 0 = not escalated, 1 = first human-wait escalation sent, 2 = second sent.
    pub escalation_stage: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadlineGuardRule {
    pub kind: Option<DeadlineGuardKind>,
    pub threshold_reached: Option<bool>,
    pub escalation_stage: Option<u8>,
    pub action: DeadlineGuardAction,
    pub rationale: &'static str,
}

// @table:decisions object=DeadlineGuard module=lifecycle-deadline
/// Exact finite policy for deterministic deadlines. No rescue/re-enqueue row exists.
pub const DEADLINE_GUARD_TABLE: &[DeadlineGuardRule] = &[
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::ActiveTurn),
        threshold_reached: Some(false),
        escalation_stage: None,
        action: DeadlineGuardAction::KeepWaiting,
        rationale: "运行轮次未达硬超时阈值",
    },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::ActiveTurn),
        threshold_reached: Some(true),
        escalation_stage: None,
        action: DeadlineGuardAction::FailActiveTurnHardTimeout,
        rationale: "运行轮次达到硬超时，确定性失败并由接力状态机通知父任务与下游依赖",
    },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::HumanWait),
        threshold_reached: Some(false),
        escalation_stage: None,
        action: DeadlineGuardAction::KeepWaiting,
        rationale: "人类等待未达首阶段超时阈值",
    },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::HumanWait),
        threshold_reached: Some(true),
        escalation_stage: Some(0),
        action: DeadlineGuardAction::EscalateHumanWaitFirst,
        rationale: "人类等待首阶段超时，直接通过 QQ Bot 提醒用户审批",
    },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::HumanWait),
        threshold_reached: Some(true),
        escalation_stage: Some(1),
        action: DeadlineGuardAction::EscalateHumanWaitSecond,
        rationale: "人类等待二次超时，再次通过 QQ Bot 提醒用户并继续等待，不转交 CEO",
    },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::HumanWait),
        threshold_reached: None,
        escalation_stage: Some(2),
        action: DeadlineGuardAction::KeepWaiting,
        rationale: "两阶段超时升级已完成，保持等待人类/CEO 明确裁决，不循环打捞",
    },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::ReadyForReview),
        threshold_reached: Some(false),
        escalation_stage: None,
        action: DeadlineGuardAction::KeepWaiting,
        rationale: "待验收未达超时阈值",
    },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::ReadyForReview),
        threshold_reached: Some(true),
        escalation_stage: None,
        action: DeadlineGuardAction::FailReadyForReviewTimeout,
        rationale: "待验收超时确定性失败收敛，绝不伪造成功",
    },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::ReadyForReviewParentBusy),
        threshold_reached: None,
        escalation_stage: None,
        action: DeadlineGuardAction::KeepWaiting,
        rationale: "父任务仍在运行、排队或阻塞等待审批，不提前判死已交付待验收子任务",
    },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::InternalApprovalWait),
        threshold_reached: Some(false),
        escalation_stage: None,
        action: DeadlineGuardAction::KeepWaiting,
        rationale: "内部审批等待未达硬超时阈值",
    },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::InternalApprovalWait),
        threshold_reached: Some(true),
        escalation_stage: None,
        action: DeadlineGuardAction::FailInternalApprovalTimeout,
        rationale: "内部审批等待超时，确定性失败并由父任务/发起者接手，不后台重发唤醒",
    },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::RootInternalApprovalWait),
        threshold_reached: Some(false),
        escalation_stage: None,
        action: DeadlineGuardAction::KeepWaiting,
        rationale: "用户根任务内部协调等待未达硬超时阈值",
    },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::RootInternalApprovalWait),
        threshold_reached: Some(true),
        escalation_stage: None,
        action: DeadlineGuardAction::EscalateInternalApprovalToHuman,
        rationale: "用户根任务内部协调超时，自动升级至人类审批收件箱，不静默判死",
    },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::OrphanedWait),
        threshold_reached: Some(false),
        escalation_stage: None,
        action: DeadlineGuardAction::KeepWaiting,
        rationale: "无阻塞对象的等待未达硬超时阈值",
    },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::OrphanedWait),
        threshold_reached: Some(true),
        escalation_stage: None,
        action: DeadlineGuardAction::FailOrphanedWaitTimeout,
        rationale: "无审批/提问/子任务/后台命令可等待的孤儿等待超时，确定性失败收口",
    },
];

fn matches<T: PartialEq>(expected: Option<T>, actual: T) -> bool {
    expected.is_none_or(|value| value == actual)
}

pub fn evaluate_deadline_guard(facts: DeadlineGuardFacts) -> DeadlineGuardAction {
    appsdk_table_engine::decide(
        &(DEADLINE_GUARD_TABLE).iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| {
            let rule = *__r;
            matches(rule.kind, facts.kind)
                && matches(rule.threshold_reached, facts.threshold_reached)
                && matches(rule.escalation_stage, facts.escalation_stage)
        },
        |__r| Ok(*__r),
    )
    .ok()
    .and_then(|__v| __v.into_iter().next())
    .map(|rule| rule.action)
    .unwrap_or(DeadlineGuardAction::KeepWaiting)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnresolvedWaitFacts {
    pub is_waiting_or_blocked: bool,
    pub is_active_or_scheduled: bool,
    pub is_paused_or_closed_or_design: bool,
    pub is_human_wait: bool,
    pub has_internal_approval: bool,
    pub is_user_root: bool,
    pub has_live_descendants: bool,
    pub has_live_delegated_peers: bool,
    pub has_live_outgoing_tickets: bool,
    pub has_pending_timers: bool,
    pub has_pending_managed_execs: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnresolvedWaitDisposition {
    SkipNotEligible,
    SkipProtectedByWaitTarget,
    Evaluate(DeadlineGuardKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnresolvedWaitAdmissionRule {
    pub is_waiting_or_blocked: Option<bool>,
    pub is_active_or_scheduled: Option<bool>,
    pub is_paused_or_closed_or_design: Option<bool>,
    pub is_human_wait: Option<bool>,
    pub has_internal_approval: Option<bool>,
    pub is_user_root: Option<bool>,
    pub has_live_descendants: Option<bool>,
    pub has_live_delegated_peers: Option<bool>,
    pub has_live_outgoing_tickets: Option<bool>,
    pub has_pending_timers: Option<bool>,
    pub has_pending_managed_execs: Option<bool>,
    pub disposition: UnresolvedWaitDisposition,
    pub rationale: &'static str,
}

// @table:decisions object=DeadlineGuard module=unresolved-wait-admission
/// Single ordered admission table classifying unresolved `Waiting`/`Blocked` tasks.
/// Runtime callers supply raw facts only and must not re-encode wait-target rules inline.
pub const UNRESOLVED_WAIT_ADMISSION_TABLE: &[UnresolvedWaitAdmissionRule] = &[
    UnresolvedWaitAdmissionRule {
        is_waiting_or_blocked: Some(false),
        is_active_or_scheduled: None,
        is_paused_or_closed_or_design: None,
        is_human_wait: None,
        has_internal_approval: None,
        is_user_root: None,
        has_live_descendants: None,
        has_live_delegated_peers: None,
        has_live_outgoing_tickets: None,
        has_pending_timers: None,
        has_pending_managed_execs: None,
        disposition: UnresolvedWaitDisposition::SkipNotEligible,
        rationale: "非 Waiting/Blocked 状态不进入未决等待超时判定",
    },
    UnresolvedWaitAdmissionRule {
        is_waiting_or_blocked: None,
        is_active_or_scheduled: None,
        is_paused_or_closed_or_design: Some(true),
        is_human_wait: None,
        has_internal_approval: None,
        is_user_root: None,
        has_live_descendants: None,
        has_live_delegated_peers: None,
        has_live_outgoing_tickets: None,
        has_pending_timers: None,
        has_pending_managed_execs: None,
        disposition: UnresolvedWaitDisposition::SkipNotEligible,
        rationale: "已暂停、已关闭或设计成员任务不进入未决等待超时判定",
    },
    UnresolvedWaitAdmissionRule {
        is_waiting_or_blocked: None,
        is_active_or_scheduled: Some(true),
        is_paused_or_closed_or_design: None,
        is_human_wait: None,
        has_internal_approval: None,
        is_user_root: None,
        has_live_descendants: None,
        has_live_delegated_peers: None,
        has_live_outgoing_tickets: None,
        has_pending_timers: None,
        has_pending_managed_execs: None,
        disposition: UnresolvedWaitDisposition::SkipNotEligible,
        rationale: "仍在 active/queue/pending_requeue/pending_coalesced_wakes 中的任务跳过超时判定",
    },
    UnresolvedWaitAdmissionRule {
        is_waiting_or_blocked: None,
        is_active_or_scheduled: None,
        is_paused_or_closed_or_design: None,
        is_human_wait: Some(true),
        has_internal_approval: None,
        is_user_root: None,
        has_live_descendants: None,
        has_live_delegated_peers: None,
        has_live_outgoing_tickets: None,
        has_pending_timers: None,
        has_pending_managed_execs: None,
        disposition: UnresolvedWaitDisposition::SkipNotEligible,
        rationale: "等待人类审批或提问由两阶段人类等待超时策略接管",
    },
    UnresolvedWaitAdmissionRule {
        is_waiting_or_blocked: None,
        is_active_or_scheduled: None,
        is_paused_or_closed_or_design: None,
        is_human_wait: None,
        has_internal_approval: None,
        is_user_root: None,
        has_live_descendants: Some(true),
        has_live_delegated_peers: None,
        has_live_outgoing_tickets: None,
        has_pending_timers: None,
        has_pending_managed_execs: None,
        disposition: UnresolvedWaitDisposition::SkipProtectedByWaitTarget,
        rationale: "存在活跃直属子任务，保护任务不触发未决等待超时",
    },
    UnresolvedWaitAdmissionRule {
        is_waiting_or_blocked: None,
        is_active_or_scheduled: None,
        is_paused_or_closed_or_design: None,
        is_human_wait: None,
        has_internal_approval: None,
        is_user_root: None,
        has_live_descendants: None,
        has_live_delegated_peers: None,
        has_live_outgoing_tickets: None,
        has_pending_timers: None,
        has_pending_managed_execs: Some(true),
        disposition: UnresolvedWaitDisposition::SkipProtectedByWaitTarget,
        rationale: "存在运行中或待回投的非取消托管命令，保护任务不触发未决等待超时",
    },
    UnresolvedWaitAdmissionRule {
        is_waiting_or_blocked: None,
        is_active_or_scheduled: None,
        is_paused_or_closed_or_design: None,
        is_human_wait: None,
        has_internal_approval: Some(false),
        is_user_root: None,
        has_live_descendants: None,
        has_live_delegated_peers: Some(true),
        has_live_outgoing_tickets: None,
        has_pending_timers: None,
        has_pending_managed_execs: None,
        disposition: UnresolvedWaitDisposition::SkipProtectedByWaitTarget,
        rationale: "共享主会话存在活跃委托后台任务，保护其不触发孤儿等待超时",
    },
    UnresolvedWaitAdmissionRule {
        is_waiting_or_blocked: None,
        is_active_or_scheduled: None,
        is_paused_or_closed_or_design: None,
        is_human_wait: None,
        has_internal_approval: Some(false),
        is_user_root: None,
        has_live_descendants: None,
        has_live_delegated_peers: None,
        has_live_outgoing_tickets: Some(true),
        has_pending_timers: None,
        has_pending_managed_execs: None,
        disposition: UnresolvedWaitDisposition::SkipProtectedByWaitTarget,
        rationale: "存在活跃跨项目外发工单，保护任务不触发孤儿等待超时",
    },
    UnresolvedWaitAdmissionRule {
        is_waiting_or_blocked: None,
        is_active_or_scheduled: None,
        is_paused_or_closed_or_design: None,
        is_human_wait: None,
        has_internal_approval: Some(false),
        is_user_root: None,
        has_live_descendants: None,
        has_live_delegated_peers: None,
        has_live_outgoing_tickets: None,
        has_pending_timers: Some(true),
        has_pending_managed_execs: None,
        disposition: UnresolvedWaitDisposition::SkipProtectedByWaitTarget,
        rationale: "存在挂起定时器，保护任务不触发孤儿等待超时",
    },
    UnresolvedWaitAdmissionRule {
        is_waiting_or_blocked: None,
        is_active_or_scheduled: None,
        is_paused_or_closed_or_design: None,
        is_human_wait: None,
        has_internal_approval: Some(true),
        is_user_root: Some(true),
        has_live_descendants: None,
        has_live_delegated_peers: None,
        has_live_outgoing_tickets: None,
        has_pending_timers: None,
        has_pending_managed_execs: None,
        disposition: UnresolvedWaitDisposition::Evaluate(
            DeadlineGuardKind::RootInternalApprovalWait,
        ),
        rationale: "用户根任务内部协调等待超时时升级至人类审批收件箱",
    },
    UnresolvedWaitAdmissionRule {
        is_waiting_or_blocked: None,
        is_active_or_scheduled: None,
        is_paused_or_closed_or_design: None,
        is_human_wait: None,
        has_internal_approval: Some(true),
        is_user_root: Some(false),
        has_live_descendants: None,
        has_live_delegated_peers: None,
        has_live_outgoing_tickets: None,
        has_pending_timers: None,
        has_pending_managed_execs: None,
        disposition: UnresolvedWaitDisposition::Evaluate(DeadlineGuardKind::InternalApprovalWait),
        rationale: "非根任务内部审批等待超时时确定性失败收口",
    },
    UnresolvedWaitAdmissionRule {
        is_waiting_or_blocked: None,
        is_active_or_scheduled: None,
        is_paused_or_closed_or_design: None,
        is_human_wait: None,
        has_internal_approval: Some(false),
        is_user_root: None,
        has_live_descendants: None,
        has_live_delegated_peers: None,
        has_live_outgoing_tickets: None,
        has_pending_timers: None,
        has_pending_managed_execs: None,
        disposition: UnresolvedWaitDisposition::Evaluate(DeadlineGuardKind::OrphanedWait),
        rationale: "无任何有效等待对象的孤儿等待进入超时判定",
    },
];

pub fn evaluate_unresolved_wait_disposition(
    facts: UnresolvedWaitFacts,
) -> UnresolvedWaitDisposition {
    appsdk_table_engine::decide(
        &(UNRESOLVED_WAIT_ADMISSION_TABLE).iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| {
            let rule = *__r;
            matches(rule.is_waiting_or_blocked, facts.is_waiting_or_blocked)
                && matches(rule.is_active_or_scheduled, facts.is_active_or_scheduled)
                && matches(
                    rule.is_paused_or_closed_or_design,
                    facts.is_paused_or_closed_or_design,
                )
                && matches(rule.is_human_wait, facts.is_human_wait)
                && matches(rule.has_internal_approval, facts.has_internal_approval)
                && matches(rule.is_user_root, facts.is_user_root)
                && matches(rule.has_live_descendants, facts.has_live_descendants)
                && matches(
                    rule.has_live_delegated_peers,
                    facts.has_live_delegated_peers,
                )
                && matches(
                    rule.has_live_outgoing_tickets,
                    facts.has_live_outgoing_tickets,
                )
                && matches(rule.has_pending_timers, facts.has_pending_timers)
                && matches(
                    rule.has_pending_managed_execs,
                    facts.has_pending_managed_execs,
                )
        },
        |__r| Ok(*__r),
    )
    .ok()
    .and_then(|__v| __v.into_iter().next())
    .map(|rule| rule.disposition)
    .unwrap_or(UnresolvedWaitDisposition::SkipNotEligible)
}

pub fn evaluate_unresolved_wait_guard(
    facts: UnresolvedWaitFacts,
    threshold_reached: bool,
) -> DeadlineGuardAction {
    match evaluate_unresolved_wait_disposition(facts) {
        UnresolvedWaitDisposition::SkipNotEligible
        | UnresolvedWaitDisposition::SkipProtectedByWaitTarget => DeadlineGuardAction::KeepWaiting,
        UnresolvedWaitDisposition::Evaluate(kind) => evaluate_deadline_guard(DeadlineGuardFacts {
            kind,
            threshold_reached,
            escalation_stage: 0,
        }),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActiveTurnTimeoutDisposition {
    KeepRunning,
    FailInactivityTimeout,
    FailAbsoluteTurnCeiling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveTurnTimeoutFacts {
    pub inactivity_elapsed_secs: u64,
    pub inactivity_limit_secs: u64,
    pub total_elapsed_secs: u64,
    pub absolute_limit_secs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveTurnTimeoutRule {
    pub inactivity_reached: Option<bool>,
    pub absolute_reached: Option<bool>,
    pub disposition: ActiveTurnTimeoutDisposition,
    pub rationale: &'static str,
}

/// Ordered active-turn timeout policy: ongoing real progress keeps long turns alive until
/// either inactivity reaches `inactivity_limit_secs` (default 1800s) or total turn runtime
/// hits `absolute_limit_secs` (default 14400s / 4h).
// @table:decisions object=ActiveTurnTimeoutPolicy module=deadline_guard_op
pub const ACTIVE_TURN_TIMEOUT_POLICY_TABLE: &[ActiveTurnTimeoutRule] = &[
    ActiveTurnTimeoutRule {
        inactivity_reached: Some(true),
        absolute_reached: None,
        disposition: ActiveTurnTimeoutDisposition::FailInactivityTimeout,
        rationale: "运行轮次连续无真实进展超过静默超时上限，确定性失败释放槽位",
    },
    ActiveTurnTimeoutRule {
        inactivity_reached: Some(false),
        absolute_reached: Some(true),
        disposition: ActiveTurnTimeoutDisposition::FailAbsoluteTurnCeiling,
        rationale: "运行轮次虽有零星进展但达到绝对兜底时长上限，确定性失败收口",
    },
    ActiveTurnTimeoutRule {
        inactivity_reached: Some(false),
        absolute_reached: Some(false),
        disposition: ActiveTurnTimeoutDisposition::KeepRunning,
        rationale: "运行轮次仍在持续产出真实进展且未达绝对上限，保持运行",
    },
];

pub fn evaluate_active_turn_timeout(
    facts: ActiveTurnTimeoutFacts,
) -> ActiveTurnTimeoutDisposition {
    let inactivity_reached = facts.inactivity_elapsed_secs >= facts.inactivity_limit_secs;
    let absolute_reached = facts.total_elapsed_secs >= facts.absolute_limit_secs;
    appsdk_table_engine::decide(
        &ACTIVE_TURN_TIMEOUT_POLICY_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| {
            let rule = *__r;
            matches(rule.inactivity_reached, inactivity_reached)
                && matches(rule.absolute_reached, absolute_reached)
        },
        |__r| Ok(*__r),
    )
    .ok()
    .and_then(|v| v.into_iter().next())
    .map(|rule| rule.disposition)
    .expect("ACTIVE_TURN_TIMEOUT_POLICY_TABLE is total")
}

