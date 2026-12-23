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

/// @table:decisions object=DeadlineGuard module=lifecycle-deadline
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
        rationale: "人类等待首阶段超时，提交 CEO 核对用户原则或联系用户",
    },
    DeadlineGuardRule {
        kind: Some(DeadlineGuardKind::HumanWait),
        threshold_reached: Some(true),
        escalation_stage: Some(1),
        action: DeadlineGuardAction::EscalateHumanWaitSecond,
        rationale: "人类等待二次超时，提交 CEO 在授权范围内裁决并汇报",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadline_guard_actions_are_bounded_and_fail_closed() {
        assert_eq!(
            evaluate_deadline_guard(DeadlineGuardFacts {
                kind: DeadlineGuardKind::ActiveTurn,
                threshold_reached: true,
                escalation_stage: 0,
            }),
            DeadlineGuardAction::FailActiveTurnHardTimeout
        );
        assert_eq!(
            evaluate_deadline_guard(DeadlineGuardFacts {
                kind: DeadlineGuardKind::HumanWait,
                threshold_reached: true,
                escalation_stage: 0,
            }),
            DeadlineGuardAction::EscalateHumanWaitFirst
        );
        assert_eq!(
            evaluate_deadline_guard(DeadlineGuardFacts {
                kind: DeadlineGuardKind::HumanWait,
                threshold_reached: true,
                escalation_stage: 1,
            }),
            DeadlineGuardAction::EscalateHumanWaitSecond
        );
        assert_eq!(
            evaluate_deadline_guard(DeadlineGuardFacts {
                kind: DeadlineGuardKind::HumanWait,
                threshold_reached: true,
                escalation_stage: 2,
            }),
            DeadlineGuardAction::KeepWaiting
        );
        assert_eq!(
            evaluate_deadline_guard(DeadlineGuardFacts {
                kind: DeadlineGuardKind::ReadyForReview,
                threshold_reached: true,
                escalation_stage: 0,
            }),
            DeadlineGuardAction::FailReadyForReviewTimeout
        );
        assert_eq!(
            evaluate_deadline_guard(DeadlineGuardFacts {
                kind: DeadlineGuardKind::InternalApprovalWait,
                threshold_reached: true,
                escalation_stage: 0,
            }),
            DeadlineGuardAction::FailInternalApprovalTimeout
        );
        assert_eq!(
            evaluate_deadline_guard(DeadlineGuardFacts {
                kind: DeadlineGuardKind::OrphanedWait,
                threshold_reached: true,
                escalation_stage: 0,
            }),
            DeadlineGuardAction::FailOrphanedWaitTimeout
        );
    }
}
