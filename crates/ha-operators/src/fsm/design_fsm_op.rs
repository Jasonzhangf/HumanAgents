//! Pure FSM Operator for Multi-Model `DesignSession` lifecycle and UI/runtime operation enablement.

use super::table_engine::{table_enabled_operations, table_evaluate_transition, TransitionRule};
use super::EnabledOp;
use ha_types::{DesignRoundStatus, DesignSessionStatus};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesignOp {
    Start,
    Pause,
    Resume,
    Revise,
    Approve,
    Fail,
    Stop,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesignRoundOp {
    BeginReview,
    Complete,
    Fail,
}

const ALL_DESIGN_OPS: &[DesignOp] = &[
    DesignOp::Start,
    DesignOp::Pause,
    DesignOp::Resume,
    DesignOp::Revise,
    DesignOp::Approve,
    DesignOp::Fail,
    DesignOp::Stop,
    DesignOp::Delete,
];

const DESIGN_SESSION_TRANSITIONS: &[TransitionRule<DesignSessionStatus, DesignOp>] = &[
    TransitionRule::new(DesignSessionStatus::Ready, DesignOp::Start, DesignSessionStatus::Running),
    TransitionRule::new(DesignSessionStatus::Running, DesignOp::Pause, DesignSessionStatus::PausedForHuman),
    TransitionRule::new(DesignSessionStatus::PausedForHuman, DesignOp::Resume, DesignSessionStatus::Running),
    TransitionRule::new(DesignSessionStatus::Stopped, DesignOp::Resume, DesignSessionStatus::Running),
    TransitionRule::new(DesignSessionStatus::Failed, DesignOp::Resume, DesignSessionStatus::Running),
    TransitionRule::new(DesignSessionStatus::PausedForHuman, DesignOp::Revise, DesignSessionStatus::Running),
    TransitionRule::new(DesignSessionStatus::Stopped, DesignOp::Revise, DesignSessionStatus::Running),
    TransitionRule::new(DesignSessionStatus::Failed, DesignOp::Revise, DesignSessionStatus::Running),
    TransitionRule::new(DesignSessionStatus::Approved, DesignOp::Revise, DesignSessionStatus::Running),
    TransitionRule::new(DesignSessionStatus::Ready, DesignOp::Approve, DesignSessionStatus::Approved),
    TransitionRule::new(DesignSessionStatus::Running, DesignOp::Approve, DesignSessionStatus::Approved),
    TransitionRule::new(DesignSessionStatus::PausedForHuman, DesignOp::Approve, DesignSessionStatus::Approved),
    TransitionRule::new(DesignSessionStatus::Stopped, DesignOp::Approve, DesignSessionStatus::Approved),
    TransitionRule::new(DesignSessionStatus::Failed, DesignOp::Approve, DesignSessionStatus::Approved),
    TransitionRule::new(DesignSessionStatus::Running, DesignOp::Fail, DesignSessionStatus::Failed),
    TransitionRule::new(DesignSessionStatus::Running, DesignOp::Stop, DesignSessionStatus::Stopped),
    TransitionRule::new(DesignSessionStatus::PausedForHuman, DesignOp::Stop, DesignSessionStatus::Stopped),
    TransitionRule::new(DesignSessionStatus::Ready, DesignOp::Delete, DesignSessionStatus::Ready),
    TransitionRule::new(DesignSessionStatus::PausedForHuman, DesignOp::Delete, DesignSessionStatus::PausedForHuman),
    TransitionRule::new(DesignSessionStatus::Approved, DesignOp::Delete, DesignSessionStatus::Approved),
    TransitionRule::new(DesignSessionStatus::Stopped, DesignOp::Delete, DesignSessionStatus::Stopped),
    TransitionRule::new(DesignSessionStatus::Failed, DesignOp::Delete, DesignSessionStatus::Failed),
];

fn design_session_deny_reason(_status: DesignSessionStatus, op: DesignOp) -> &'static str {
    match op {
        DesignOp::Start => "仅就绪（ready）态可启动设计会审",
        DesignOp::Pause => "仅运行中（running）态可暂停等待人工",
        DesignOp::Resume => "当前状态无需或不可恢复运行",
        DesignOp::Revise => "运行中或尚未开始的会话不可直接发起修订",
        DesignOp::Approve => "该设计方案已批准",
        DesignOp::Fail => "仅运行中会话可转入失败态",
        DesignOp::Stop => "仅运行中或待人工暂停会话可停止",
        DesignOp::Delete => "请先停止运行中的设计会审再删除",
    }
}

/// Pure table-driven operation-enablement query for `DesignSession`.
pub fn enabled_design_operations(
    status: DesignSessionStatus,
    has_draft: bool,
) -> Vec<EnabledOp<DesignOp>> {
    table_enabled_operations(status, ALL_DESIGN_OPS, DESIGN_SESSION_TRANSITIONS, design_session_deny_reason)
        .into_iter()
        .map(|op| {
            if op.op == DesignOp::Approve && op.enabled && !has_draft {
                EnabledOp::deny(DesignOp::Approve, "尚未产出可批准的设计草稿")
            } else {
                op
            }
        })
        .collect()
}

const ALL_DESIGN_ROUND_OPS: &[DesignRoundOp] = &[
    DesignRoundOp::BeginReview,
    DesignRoundOp::Complete,
    DesignRoundOp::Fail,
];
// @table:transitions object=DesignRound module=design initial=Authoring,Failed terminal=Completed,Failed
const DESIGN_ROUND_TRANSITIONS: &[TransitionRule<DesignRoundStatus, DesignRoundOp>] = &[
    TransitionRule::new(DesignRoundStatus::Authoring, DesignRoundOp::BeginReview, DesignRoundStatus::Reviewing),
    TransitionRule::new(DesignRoundStatus::Reviewing, DesignRoundOp::BeginReview, DesignRoundStatus::Reviewing),
    TransitionRule::new(DesignRoundStatus::Failed, DesignRoundOp::BeginReview, DesignRoundStatus::Reviewing),
    TransitionRule::new(DesignRoundStatus::Authoring, DesignRoundOp::Fail, DesignRoundStatus::Failed),
    TransitionRule::new(DesignRoundStatus::Reviewing, DesignRoundOp::Complete, DesignRoundStatus::Completed),
    TransitionRule::new(DesignRoundStatus::Reviewing, DesignRoundOp::Fail, DesignRoundStatus::Failed),
];

fn design_round_deny_reason(_status: DesignRoundStatus, op: DesignRoundOp) -> &'static str {
    match op {
        DesignRoundOp::BeginReview => "仅主笔撰写态可进入评审阶段",
        DesignRoundOp::Complete => "仅评审态可完成本轮",
        DesignRoundOp::Fail => "本轮已处于终态",
    }
}

/// Pure table-driven operation-enablement query for `DesignRoundStatus`.
pub fn enabled_design_round_operations(status: DesignRoundStatus) -> Vec<EnabledOp<DesignRoundOp>> {
    table_enabled_operations(status, ALL_DESIGN_ROUND_OPS, DESIGN_ROUND_TRANSITIONS, design_round_deny_reason)
}

/// Pure table-driven state-transition evaluator for `DesignRoundStatus`.
pub fn evaluate_design_round_transition(
    status: DesignRoundStatus,
    op: DesignRoundOp,
) -> Result<DesignRoundStatus, String> {
    table_evaluate_transition(status, op, DESIGN_ROUND_TRANSITIONS, design_round_deny_reason)
}

/// Pure table-driven state-transition validator for `DesignSessionStatus`.
pub fn evaluate_design_transition(
    status: DesignSessionStatus,
    op: DesignOp,
    has_draft: bool,
) -> Result<DesignSessionStatus, String> {
    let next = table_evaluate_transition(
        status,
        op,
        DESIGN_SESSION_TRANSITIONS,
        design_session_deny_reason,
    )?;
    if op == DesignOp::Approve && !has_draft {
        return Err("尚未产出可批准的设计草稿".to_string());
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn design_fsm_enforces_legal_edges_and_draft_requirement_for_approve() {
        assert_eq!(
            evaluate_design_transition(DesignSessionStatus::Ready, DesignOp::Start, false).unwrap(),
            DesignSessionStatus::Running
        );
        assert_eq!(
            evaluate_design_transition(DesignSessionStatus::Running, DesignOp::Approve, true).unwrap(),
            DesignSessionStatus::Approved
        );
        assert_eq!(
            evaluate_design_transition(DesignSessionStatus::Running, DesignOp::Fail, false).unwrap(),
            DesignSessionStatus::Failed
        );
        assert!(evaluate_design_transition(DesignSessionStatus::Running, DesignOp::Delete, true).is_err());
        assert_eq!(
            evaluate_design_round_transition(DesignRoundStatus::Authoring, DesignRoundOp::BeginReview).unwrap(),
            DesignRoundStatus::Reviewing
        );
        assert_eq!(
            evaluate_design_round_transition(DesignRoundStatus::Reviewing, DesignRoundOp::Complete).unwrap(),
            DesignRoundStatus::Completed
        );
        assert!(evaluate_design_transition(DesignSessionStatus::PausedForHuman, DesignOp::Approve, false).is_err());
        assert_eq!(
            evaluate_design_transition(DesignSessionStatus::PausedForHuman, DesignOp::Approve, true).unwrap(),
            DesignSessionStatus::Approved
        );
        assert_eq!(
            evaluate_design_transition(DesignSessionStatus::Approved, DesignOp::Revise, true).unwrap(),
            DesignSessionStatus::Running
        );
    }
}
