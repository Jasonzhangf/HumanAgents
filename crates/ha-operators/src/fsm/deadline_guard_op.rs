// @evolution:slow-bedrock
//! Deterministic deadline policy for bounded fail-fast and explicit escalation.
//!
//! This module deliberately owns only finite, clock-based decisions. It never
//! guesses progress, never re-enqueues stalled work, and never synthesizes a
//! recovery prompt. Runtime shells supply elapsed time facts and execute the
//! single returned action.

use ha_types::table_rule;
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

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct DeadlineGuardRule {
        pub kind: Option<DeadlineGuardKind>,
        pub threshold_reached: Option<bool>,
        pub escalation_stage: Option<u8>,
        pub action: DeadlineGuardAction = DeadlineGuardAction::KeepWaiting,
        pub rationale: &'static str,
    }
}

// @table:decisions object=DeadlineGuard module=lifecycle-deadline
/// Exact finite policy for deterministic deadlines. No rescue/re-enqueue row exists.
pub const DEADLINE_GUARD_TABLE: &[DeadlineGuardRule] = &[
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::ActiveTurn),
        threshold_reached: Some(false),
        action: DeadlineGuardAction::KeepWaiting,
        rationale: "运行轮次未达硬超时阈值",
            ..DeadlineGuardRule::dflt()
        },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::ActiveTurn),
        threshold_reached: Some(true),
        action: DeadlineGuardAction::FailActiveTurnHardTimeout,
        rationale: "运行轮次达到硬超时，确定性失败并由接力状态机通知父任务与下游依赖",
            ..DeadlineGuardRule::dflt()
        },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::HumanWait),
        threshold_reached: Some(false),
        action: DeadlineGuardAction::KeepWaiting,
        rationale: "人类等待未达首阶段超时阈值",
            ..DeadlineGuardRule::dflt()
        },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::HumanWait),
        threshold_reached: Some(true),
        escalation_stage: Some(0),
        action: DeadlineGuardAction::EscalateHumanWaitFirst,
        rationale: "人类等待首阶段超时，直接通过外部通道提醒用户审批",
            ..DeadlineGuardRule::dflt()
        },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::HumanWait),
        threshold_reached: Some(true),
        escalation_stage: Some(1),
        action: DeadlineGuardAction::EscalateHumanWaitSecond,
        rationale: "人类等待二次超时，再次通过外部通道提醒用户并继续等待，不转交 CEO",
            ..DeadlineGuardRule::dflt()
        },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::HumanWait),
        escalation_stage: Some(2),
        action: DeadlineGuardAction::KeepWaiting,
        rationale: "两阶段超时升级已完成，保持等待人类/CEO 明确裁决，不循环打捞",
            ..DeadlineGuardRule::dflt()
        },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::ReadyForReview),
        threshold_reached: Some(false),
        action: DeadlineGuardAction::KeepWaiting,
        rationale: "待验收未达超时阈值",
            ..DeadlineGuardRule::dflt()
        },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::ReadyForReview),
        threshold_reached: Some(true),
        action: DeadlineGuardAction::FailReadyForReviewTimeout,
        rationale: "待验收超时确定性失败收敛，绝不伪造成功",
            ..DeadlineGuardRule::dflt()
        },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::ReadyForReviewParentBusy),
        action: DeadlineGuardAction::KeepWaiting,
        rationale: "父任务仍在运行、排队或阻塞等待审批，不提前判死已交付待验收子任务",
            ..DeadlineGuardRule::dflt()
        },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::InternalApprovalWait),
        threshold_reached: Some(false),
        action: DeadlineGuardAction::KeepWaiting,
        rationale: "内部审批等待未达硬超时阈值",
            ..DeadlineGuardRule::dflt()
        },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::InternalApprovalWait),
        threshold_reached: Some(true),
        action: DeadlineGuardAction::FailInternalApprovalTimeout,
        rationale: "内部审批等待超时，确定性失败并由父任务/发起者接手，不后台重发唤醒",
            ..DeadlineGuardRule::dflt()
        },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::RootInternalApprovalWait),
        threshold_reached: Some(false),
        action: DeadlineGuardAction::KeepWaiting,
        rationale: "用户根任务内部协调等待未达硬超时阈值",
            ..DeadlineGuardRule::dflt()
        },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::RootInternalApprovalWait),
        threshold_reached: Some(true),
        action: DeadlineGuardAction::EscalateInternalApprovalToHuman,
        rationale: "用户根任务内部协调超时，自动升级至人类审批收件箱，不静默判死",
            ..DeadlineGuardRule::dflt()
        },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::OrphanedWait),
        threshold_reached: Some(false),
        action: DeadlineGuardAction::KeepWaiting,
        rationale: "无阻塞对象的等待未达硬超时阈值",
            ..DeadlineGuardRule::dflt()
        },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::OrphanedWait),
        threshold_reached: Some(true),
        action: DeadlineGuardAction::FailOrphanedWaitTimeout,
        rationale: "无审批/提问/子任务/后台命令可等待的孤儿等待超时，确定性失败收口",
            ..DeadlineGuardRule::dflt()
        },
];

fn matches<T: PartialEq>(expected: Option<T>, actual: T) -> bool {
    expected.is_none_or(|value| value == actual)
}

pub fn evaluate_deadline_guard(facts: DeadlineGuardFacts) -> DeadlineGuardAction {
    Ok::<_, &'static str>(appsdk_table_engine::ordered(DEADLINE_GUARD_TABLE, |rule| { matches(rule.kind, facts.kind)
                && matches(rule.threshold_reached, facts.threshold_reached)
                && matches(rule.escalation_stage, facts.escalation_stage) })).ok().flatten()
    .map(|rule| rule.action)
    .unwrap_or(DeadlineGuardAction::KeepWaiting)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnresolvedWaitFacts {
    pub is_waiting_or_blocked: bool,
    pub is_active_or_scheduled: bool,
    pub is_paused_or_closed_or_design: bool,
    pub is_human_wait: bool,
    pub is_interactive_user_session: bool,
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

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct UnresolvedWaitAdmissionRule {
        pub is_waiting_or_blocked: Option<bool>,
        pub is_active_or_scheduled: Option<bool>,
        pub is_paused_or_closed_or_design: Option<bool>,
        pub is_human_wait: Option<bool>,
        pub is_interactive_user_session: Option<bool>,
        pub has_internal_approval: Option<bool>,
        pub is_user_root: Option<bool>,
        pub has_live_descendants: Option<bool>,
        pub has_live_delegated_peers: Option<bool>,
        pub has_live_outgoing_tickets: Option<bool>,
        pub has_pending_timers: Option<bool>,
        pub has_pending_managed_execs: Option<bool>,
        pub disposition: UnresolvedWaitDisposition = UnresolvedWaitDisposition::SkipNotEligible,
        pub rationale: &'static str,
    }
}

// @table:decisions object=DeadlineGuard module=unresolved-wait-admission
/// Single ordered admission table classifying unresolved `Waiting`/`Blocked` tasks.
/// Runtime callers supply raw facts only and must not re-encode wait-target rules inline.
pub const UNRESOLVED_WAIT_ADMISSION_TABLE: &[UnresolvedWaitAdmissionRule] = &[
    UnresolvedWaitAdmissionRule {
        is_waiting_or_blocked: Some(false),
        disposition: UnresolvedWaitDisposition::SkipNotEligible,
        rationale: "非 Waiting/Blocked 状态不进入未决等待超时判定",
            ..UnresolvedWaitAdmissionRule::dflt()
        },
    UnresolvedWaitAdmissionRule {
        is_paused_or_closed_or_design: Some(true),
        disposition: UnresolvedWaitDisposition::SkipNotEligible,
        rationale: "已暂停、已关闭或设计成员任务不进入未决等待超时判定",
            ..UnresolvedWaitAdmissionRule::dflt()
        },
    UnresolvedWaitAdmissionRule {
        is_active_or_scheduled: Some(true),
        disposition: UnresolvedWaitDisposition::SkipNotEligible,
        rationale: "仍在 active/queue/pending_requeue/pending_coalesced_wakes 中的任务跳过超时判定",
            ..UnresolvedWaitAdmissionRule::dflt()
        },
    UnresolvedWaitAdmissionRule {
        is_human_wait: Some(true),
        disposition: UnresolvedWaitDisposition::SkipNotEligible,
        rationale: "等待人类审批或提问由两阶段人类等待超时策略接管",
            ..UnresolvedWaitAdmissionRule::dflt()
        },
    UnresolvedWaitAdmissionRule {
        has_internal_approval: Some(false),
        is_interactive_user_session: Some(true),
        disposition: UnresolvedWaitDisposition::SkipNotEligible,
        rationale: "用户交互根会话无内部审批阻塞时等待用户继续交互，不触发孤儿等待超时失败",
            ..UnresolvedWaitAdmissionRule::dflt()
        },
    UnresolvedWaitAdmissionRule {
        has_live_descendants: Some(true),
        disposition: UnresolvedWaitDisposition::SkipProtectedByWaitTarget,
        rationale: "存在活跃直属子任务，保护任务不触发未决等待超时",
            ..UnresolvedWaitAdmissionRule::dflt()
        },
    UnresolvedWaitAdmissionRule {
        has_pending_managed_execs: Some(true),
        disposition: UnresolvedWaitDisposition::SkipProtectedByWaitTarget,
        rationale: "存在运行中或待回投的非取消托管命令，保护任务不触发未决等待超时",
            ..UnresolvedWaitAdmissionRule::dflt()
        },
    UnresolvedWaitAdmissionRule {
        has_internal_approval: Some(false),
        has_live_delegated_peers: Some(true),
        disposition: UnresolvedWaitDisposition::SkipProtectedByWaitTarget,
        rationale: "共享主会话存在活跃委托后台任务，保护其不触发孤儿等待超时",
            ..UnresolvedWaitAdmissionRule::dflt()
        },
    UnresolvedWaitAdmissionRule {
        has_internal_approval: Some(false),
        has_live_outgoing_tickets: Some(true),
        disposition: UnresolvedWaitDisposition::SkipProtectedByWaitTarget,
        rationale: "存在活跃跨项目外发工单，保护任务不触发孤儿等待超时",
            ..UnresolvedWaitAdmissionRule::dflt()
        },
    UnresolvedWaitAdmissionRule {
        has_internal_approval: Some(false),
        has_pending_timers: Some(true),
        disposition: UnresolvedWaitDisposition::SkipProtectedByWaitTarget,
        rationale: "存在挂起定时器，保护任务不触发孤儿等待超时",
            ..UnresolvedWaitAdmissionRule::dflt()
        },
    UnresolvedWaitAdmissionRule {
        has_internal_approval: Some(true),
        is_user_root: Some(true),
        disposition: UnresolvedWaitDisposition::Evaluate(
            DeadlineGuardKind::RootInternalApprovalWait,
        ),
        rationale: "用户根任务内部协调等待超时时升级至人类审批收件箱",
            ..UnresolvedWaitAdmissionRule::dflt()
        },
    UnresolvedWaitAdmissionRule {
        has_internal_approval: Some(true),
        is_user_root: Some(false),
        disposition: UnresolvedWaitDisposition::Evaluate(DeadlineGuardKind::InternalApprovalWait),
        rationale: "非根任务内部审批等待超时时确定性失败收口",
            ..UnresolvedWaitAdmissionRule::dflt()
        },
    UnresolvedWaitAdmissionRule {
        has_internal_approval: Some(false),
        disposition: UnresolvedWaitDisposition::Evaluate(DeadlineGuardKind::OrphanedWait),
        rationale: "无任何有效等待对象的孤儿等待进入超时判定",
            ..UnresolvedWaitAdmissionRule::dflt()
        },
];

pub fn evaluate_unresolved_wait_disposition(
    facts: UnresolvedWaitFacts,
) -> UnresolvedWaitDisposition {
    Ok::<_, &'static str>(appsdk_table_engine::ordered(UNRESOLVED_WAIT_ADMISSION_TABLE, |rule| { matches(rule.is_waiting_or_blocked, facts.is_waiting_or_blocked)
                && matches(rule.is_active_or_scheduled, facts.is_active_or_scheduled)
                && matches(
                    rule.is_paused_or_closed_or_design,
                    facts.is_paused_or_closed_or_design,
                )
                && matches(rule.is_human_wait, facts.is_human_wait)
                && matches(
                    rule.is_interactive_user_session,
                    facts.is_interactive_user_session,
                )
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
                ) })).ok().flatten()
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

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ActiveTurnTimeoutRule {
        pub inactivity_reached: Option<bool>,
        pub absolute_reached: Option<bool>,
        pub disposition: ActiveTurnTimeoutDisposition = ActiveTurnTimeoutDisposition::KeepRunning,
        pub rationale: &'static str,
    }
}

/// Ordered active-turn timeout policy: ongoing real progress keeps long turns alive until
/// either inactivity reaches `inactivity_limit_secs` (default 1800s) or total turn runtime
/// hits `absolute_limit_secs` (default 14400s / 4h).
// @table:decisions object=ActiveTurnTimeoutPolicy module=deadline_guard_op
pub const ACTIVE_TURN_TIMEOUT_POLICY_TABLE: &[ActiveTurnTimeoutRule] = &[
    ActiveTurnTimeoutRule {
        inactivity_reached: Some(true),
        disposition: ActiveTurnTimeoutDisposition::FailInactivityTimeout,
        rationale: "运行轮次连续无真实进展超过静默超时上限，确定性失败释放槽位",
            ..ActiveTurnTimeoutRule::dflt()
        },
    ActiveTurnTimeoutRule {
        inactivity_reached: Some(false),
        absolute_reached: Some(true),
        disposition: ActiveTurnTimeoutDisposition::FailAbsoluteTurnCeiling,
        rationale: "运行轮次虽有零星进展但达到绝对兜底时长上限，确定性失败收口",
            ..ActiveTurnTimeoutRule::dflt()
        },
    ActiveTurnTimeoutRule {
        inactivity_reached: Some(false),
        absolute_reached: Some(false),
        disposition: ActiveTurnTimeoutDisposition::KeepRunning,
        rationale: "运行轮次仍在持续产出真实进展且未达绝对上限，保持运行",
            ..ActiveTurnTimeoutRule::dflt()
        },
];

pub fn evaluate_active_turn_timeout(
    facts: ActiveTurnTimeoutFacts,
) -> ActiveTurnTimeoutDisposition {
    let inactivity_reached = facts.inactivity_elapsed_secs >= facts.inactivity_limit_secs;
    let absolute_reached = facts.total_elapsed_secs >= facts.absolute_limit_secs;
    appsdk_table_engine::ordered(ACTIVE_TURN_TIMEOUT_POLICY_TABLE, |rule| {
        matches(rule.inactivity_reached, inactivity_reached)
            && matches(rule.absolute_reached, absolute_reached)
    })
        .map(|rule| rule.disposition)
        .expect("ACTIVE_TURN_TIMEOUT_POLICY_TABLE is total")
}

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct HumanWaitArtifactRule {
        pub has_human_approval: Option<bool>,
        pub has_pending_ask: Option<bool>,
        pub has_waiting_question: Option<bool>,
        pub is_human_wait: bool,
    }
}

// @table:decisions object=HumanWaitArtifact module=deadline_guard_op
/// Human wait requires an actual persisted human-wait artifact; bare `TaskStage::WaitingUser`
/// without any approval, ask, or question is never treated as a valid human wait.
pub const HUMAN_WAIT_ARTIFACT_TABLE: &[HumanWaitArtifactRule] = &[
    HumanWaitArtifactRule {
        has_human_approval: Some(true),
        is_human_wait: true,
        ..HumanWaitArtifactRule::dflt()
    },
    HumanWaitArtifactRule {
        has_human_approval: Some(false),
        has_pending_ask: Some(true),
        is_human_wait: true,
        ..HumanWaitArtifactRule::dflt()
    },
    HumanWaitArtifactRule {
        has_human_approval: Some(false),
        has_pending_ask: Some(false),
        has_waiting_question: Some(true),
        is_human_wait: true,
        ..HumanWaitArtifactRule::dflt()
    },
    HumanWaitArtifactRule {
        has_human_approval: Some(false),
        has_pending_ask: Some(false),
        has_waiting_question: Some(false),
        is_human_wait: false,
        ..HumanWaitArtifactRule::dflt()
    },
];

pub fn has_human_wait_artifact(
    has_human_approval: bool,
    has_pending_ask: bool,
    has_waiting_question: bool,
) -> bool {
    appsdk_table_engine::find_rule(HUMAN_WAIT_ARTIFACT_TABLE, |rule| {
        matches(rule.has_human_approval, has_human_approval)
            && matches(rule.has_pending_ask, has_pending_ask)
            && matches(rule.has_waiting_question, has_waiting_question)
    })
    .expect("HUMAN_WAIT_ARTIFACT_TABLE must be conflict-free")
    .expect("HUMAN_WAIT_ARTIFACT_TABLE must be total")
    .is_human_wait
}

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct CorruptedWaitingUserRule {
        pub is_waiting_status: Option<bool>,
        pub is_waiting_user_stage: Option<bool>,
        pub has_human_wait_artifact: Option<bool>,
        pub has_pending_approval: Option<bool>,
        pub is_corrupted: bool,
    }
}

// @table:decisions object=CorruptedWaitingUser module=deadline_guard_op
/// Flags tasks stuck in `Waiting` + `WaitingUser` with zero approval/ask/question artifacts
/// so deadline_guard treats them as orphaned waits rather than infinite interactive waits.
pub const CORRUPTED_WAITING_USER_TABLE: &[CorruptedWaitingUserRule] = &[
    CorruptedWaitingUserRule {
        is_waiting_status: Some(true),
        is_waiting_user_stage: Some(true),
        has_human_wait_artifact: Some(false),
        has_pending_approval: Some(false),
        is_corrupted: true,
        ..CorruptedWaitingUserRule::dflt()
    },
    CorruptedWaitingUserRule {
        is_waiting_status: Some(false),
        is_corrupted: false,
        ..CorruptedWaitingUserRule::dflt()
    },
    CorruptedWaitingUserRule {
        is_waiting_status: Some(true),
        is_waiting_user_stage: Some(false),
        is_corrupted: false,
        ..CorruptedWaitingUserRule::dflt()
    },
    CorruptedWaitingUserRule {
        is_waiting_status: Some(true),
        is_waiting_user_stage: Some(true),
        has_human_wait_artifact: Some(true),
        is_corrupted: false,
        ..CorruptedWaitingUserRule::dflt()
    },
    CorruptedWaitingUserRule {
        is_waiting_status: Some(true),
        is_waiting_user_stage: Some(true),
        has_human_wait_artifact: Some(false),
        has_pending_approval: Some(true),
        is_corrupted: false,
        ..CorruptedWaitingUserRule::dflt()
    },
];

pub fn is_corrupted_waiting_user(
    is_waiting_status: bool,
    is_waiting_user_stage: bool,
    has_human_wait_artifact: bool,
    has_pending_approval: bool,
) -> bool {
    appsdk_table_engine::find_rule(CORRUPTED_WAITING_USER_TABLE, |rule| {
        matches(rule.is_waiting_status, is_waiting_status)
            && matches(rule.is_waiting_user_stage, is_waiting_user_stage)
            && matches(rule.has_human_wait_artifact, has_human_wait_artifact)
            && matches(rule.has_pending_approval, has_pending_approval)
    })
    .expect("CORRUPTED_WAITING_USER_TABLE must be conflict-free")
    .expect("CORRUPTED_WAITING_USER_TABLE must be total")
    .is_corrupted
}

