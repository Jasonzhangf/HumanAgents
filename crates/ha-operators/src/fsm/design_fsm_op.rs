// @chip:circuit-pure
//! Pure FSM Operator for Multi-Model `DesignSession` lifecycle and UI/runtime operation enablement.

use super::object_coupling_table::ha_ontology;
use super::table_engine::{
    declare_ontology_transitions, ontology_evaluate_transition, TransitionRule,
};
use super::EnabledOp;
use ha_types::{DesignRoundStatus, DesignSessionStatus};
use pipeline_runtime::ontology::{TransitionRule as OntologyTransitionRule, Transitions};
use pipeline_runtime::operators::{cmp, lut};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum DesignState {
    Ready,
    Running,
    PausedForHuman,
    Approved,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DesignStatusStateRow {
    status: DesignSessionStatus,
    state: DesignState,
}

const DESIGN_STATUS_STATE_ROWS: &[DesignStatusStateRow] = &[
    DesignStatusStateRow {
        status: DesignSessionStatus::Ready,
        state: DesignState::Ready,
    },
    DesignStatusStateRow {
        status: DesignSessionStatus::Running,
        state: DesignState::Running,
    },
    DesignStatusStateRow {
        status: DesignSessionStatus::PausedForHuman,
        state: DesignState::PausedForHuman,
    },
    DesignStatusStateRow {
        status: DesignSessionStatus::Approved,
        state: DesignState::Approved,
    },
    DesignStatusStateRow {
        status: DesignSessionStatus::Failed,
        state: DesignState::Failed,
    },
    DesignStatusStateRow {
        status: DesignSessionStatus::Stopped,
        state: DesignState::Stopped,
    },
];

impl DesignState {
    fn from_status(status: DesignSessionStatus) -> Self {
        lut::lookup_unique(DESIGN_STATUS_STATE_ROWS, |row| cmp::eq(row.status, status))
            .map(|row| row.state)
            .expect("DESIGN_STATUS_STATE_ROWS covers every DesignSessionStatus")
    }

    fn into_status(self) -> DesignSessionStatus {
        lut::lookup_unique(DESIGN_STATUS_STATE_ROWS, |row| cmp::eq(row.state, self))
            .map(|row| row.status)
            .expect("DESIGN_STATUS_STATE_ROWS covers every DesignState")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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

fn design_guard_allow(_: &bool) -> Result<(), &'static str> {
    Ok(())
}

fn design_guard_approve(has_draft: &bool) -> Result<(), &'static str> {
    (*has_draft).then_some(()).ok_or("尚未产出可批准的设计草稿")
}

const fn design_edge(
    from: DesignState,
    op: DesignOp,
    to: DesignState,
) -> OntologyTransitionRule<DesignState, DesignOp, bool> {
    OntologyTransitionRule {
        from,
        op,
        to,
        guard: design_guard_allow,
    }
}

const fn design_approve_edge(
    from: DesignState,
    to: DesignState,
) -> OntologyTransitionRule<DesignState, DesignOp, bool> {
    OntologyTransitionRule {
        from,
        op: DesignOp::Approve,
        to,
        guard: design_guard_approve,
    }
}

const DESIGN_SESSION_TRANSITIONS: &[OntologyTransitionRule<DesignState, DesignOp, bool>] = &[
    design_edge(DesignState::Ready, DesignOp::Start, DesignState::Running),
    design_edge(
        DesignState::Running,
        DesignOp::Pause,
        DesignState::PausedForHuman,
    ),
    design_edge(
        DesignState::PausedForHuman,
        DesignOp::Resume,
        DesignState::Running,
    ),
    design_edge(DesignState::Stopped, DesignOp::Resume, DesignState::Running),
    design_edge(DesignState::Failed, DesignOp::Resume, DesignState::Running),
    design_edge(
        DesignState::PausedForHuman,
        DesignOp::Revise,
        DesignState::Running,
    ),
    design_edge(DesignState::Stopped, DesignOp::Revise, DesignState::Running),
    design_edge(DesignState::Failed, DesignOp::Revise, DesignState::Running),
    design_edge(
        DesignState::Approved,
        DesignOp::Revise,
        DesignState::Running,
    ),
    design_approve_edge(DesignState::Ready, DesignState::Approved),
    design_approve_edge(DesignState::Running, DesignState::Approved),
    design_approve_edge(DesignState::PausedForHuman, DesignState::Approved),
    design_approve_edge(DesignState::Stopped, DesignState::Approved),
    design_approve_edge(DesignState::Failed, DesignState::Approved),
    design_edge(DesignState::Running, DesignOp::Fail, DesignState::Failed),
    design_edge(DesignState::Running, DesignOp::Stop, DesignState::Stopped),
    design_edge(
        DesignState::PausedForHuman,
        DesignOp::Stop,
        DesignState::Stopped,
    ),
    design_edge(DesignState::Ready, DesignOp::Delete, DesignState::Ready),
    design_edge(
        DesignState::PausedForHuman,
        DesignOp::Delete,
        DesignState::PausedForHuman,
    ),
    design_edge(
        DesignState::Approved,
        DesignOp::Delete,
        DesignState::Approved,
    ),
    design_edge(DesignState::Stopped, DesignOp::Delete, DesignState::Stopped),
    design_edge(DesignState::Failed, DesignOp::Delete, DesignState::Failed),
];

fn design_transitions() -> &'static Transitions<'static, DesignState, DesignOp, bool> {
    static TRANSITIONS: OnceLock<Transitions<'static, DesignState, DesignOp, bool>> =
        OnceLock::new();
    TRANSITIONS.get_or_init(|| {
        ha_ontology()
            .transitions("DesignSession", DESIGN_SESSION_TRANSITIONS)
            .expect("DesignSession transition table must bind cleanly against ha_ontology()")
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DesignDenyReasonRow<Op> {
    op: Op,
    reason: &'static str,
}

const DESIGN_SESSION_DENY_REASON_ROWS: &[DesignDenyReasonRow<DesignOp>] = &[
    DesignDenyReasonRow {
        op: DesignOp::Start,
        reason: "仅就绪（ready）态可启动设计会审",
    },
    DesignDenyReasonRow {
        op: DesignOp::Pause,
        reason: "仅运行中（running）态可暂停等待人工",
    },
    DesignDenyReasonRow {
        op: DesignOp::Resume,
        reason: "当前状态无需或不可恢复运行",
    },
    DesignDenyReasonRow {
        op: DesignOp::Revise,
        reason: "运行中或尚未开始的会话不可直接发起修订",
    },
    DesignDenyReasonRow {
        op: DesignOp::Approve,
        reason: "该设计方案已批准",
    },
    DesignDenyReasonRow {
        op: DesignOp::Fail,
        reason: "仅运行中会话可转入失败态",
    },
    DesignDenyReasonRow {
        op: DesignOp::Stop,
        reason: "仅运行中或待人工暂停会话可停止",
    },
    DesignDenyReasonRow {
        op: DesignOp::Delete,
        reason: "请先停止运行中的设计会审再删除",
    },
];

fn design_session_deny_reason(_status: DesignSessionStatus, op: DesignOp) -> &'static str {
    lut::lookup_unique(DESIGN_SESSION_DENY_REASON_ROWS, |row| cmp::eq(row.op, op))
        .map(|row| row.reason)
        .expect("DESIGN_SESSION_DENY_REASON_ROWS covers every DesignOp")
}

/// Canonical running predicate owned by the DesignSession FSM table.
pub fn is_design_session_running(status: DesignSessionStatus) -> bool {
    cmp::eq(DesignState::from_status(status), DesignState::Running)
}

/// Participant/model switching is allowed only outside the running state.
pub fn design_session_allows_participant_update(status: DesignSessionStatus) -> bool {
    cmp::ne(DesignState::from_status(status), DesignState::Running)
}

/// Pure ontology-bound operation-enablement query for `DesignSession`.
pub fn enabled_design_operations(
    status: DesignSessionStatus,
    has_draft: bool,
) -> Vec<EnabledOp<DesignOp>> {
    let state = DesignState::from_status(status);
    let table = design_transitions();
    ALL_DESIGN_OPS
        .iter()
        .map(|&op| {
            table
                .transition(state, op, &has_draft)
                .map(|_| EnabledOp::allow(op))
                .unwrap_or_else(|reason| {
                    EnabledOp::deny(
                        op,
                        cmp::eq(reason, "ONTOLOGY_TRANSITION_MISSING")
                            .then(|| design_session_deny_reason(status, op))
                            .unwrap_or(reason),
                    )
                })
        })
        .collect()
}

// @table:transitions object=DesignRound module=design initial=Authoring,Failed terminal=Completed,Failed
const DESIGN_ROUND_TRANSITIONS: &[TransitionRule<DesignRoundStatus, DesignRoundOp>] = &[
    TransitionRule::new(
        DesignRoundStatus::Authoring,
        DesignRoundOp::BeginReview,
        DesignRoundStatus::Reviewing,
    ),
    TransitionRule::new(
        DesignRoundStatus::Reviewing,
        DesignRoundOp::BeginReview,
        DesignRoundStatus::Reviewing,
    ),
    TransitionRule::new(
        DesignRoundStatus::Failed,
        DesignRoundOp::BeginReview,
        DesignRoundStatus::Reviewing,
    ),
    TransitionRule::new(
        DesignRoundStatus::Authoring,
        DesignRoundOp::Fail,
        DesignRoundStatus::Failed,
    ),
    TransitionRule::new(
        DesignRoundStatus::Reviewing,
        DesignRoundOp::Complete,
        DesignRoundStatus::Completed,
    ),
    TransitionRule::new(
        DesignRoundStatus::Reviewing,
        DesignRoundOp::Fail,
        DesignRoundStatus::Failed,
    ),
];

declare_ontology_transitions!(
    pub(crate) fn design_round_transitions(
        "DesignSession",
        DESIGN_ROUND_TRANSITIONS: TransitionRule<DesignRoundStatus, DesignRoundOp>
    )
);

const DESIGN_ROUND_DENY_REASON_ROWS: &[DesignDenyReasonRow<DesignRoundOp>] = &[
    DesignDenyReasonRow {
        op: DesignRoundOp::BeginReview,
        reason: "仅主笔撰写态可进入评审阶段",
    },
    DesignDenyReasonRow {
        op: DesignRoundOp::Complete,
        reason: "仅评审态可完成本轮",
    },
    DesignDenyReasonRow {
        op: DesignRoundOp::Fail,
        reason: "本轮已处于终态",
    },
];

fn design_round_deny_reason(_status: DesignRoundStatus, op: DesignRoundOp) -> &'static str {
    lut::lookup_unique(DESIGN_ROUND_DENY_REASON_ROWS, |row| cmp::eq(row.op, op))
        .map(|row| row.reason)
        .expect("DESIGN_ROUND_DENY_REASON_ROWS covers every DesignRoundOp")
}

/// Pure table-driven state-transition evaluator for `DesignRoundStatus`.
pub fn evaluate_design_round_transition(
    status: DesignRoundStatus,
    op: DesignRoundOp,
) -> Result<DesignRoundStatus, String> {
    ontology_evaluate_transition(
        design_round_transitions(),
        status,
        op,
        &(),
        design_round_deny_reason,
    )
}

/// Pure ontology-bound state-transition validator for `DesignSessionStatus`.
pub fn evaluate_design_transition(
    status: DesignSessionStatus,
    op: DesignOp,
    has_draft: bool,
) -> Result<DesignSessionStatus, String> {
    design_transitions()
        .transition(DesignState::from_status(status), op, &has_draft)
        .map(DesignState::into_status)
        .map_err(|reason| {
            cmp::eq(reason, "ONTOLOGY_TRANSITION_MISSING")
                .then(|| design_session_deny_reason(status, op).to_string())
                .unwrap_or_else(|| reason.to_string())
        })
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
            evaluate_design_transition(DesignSessionStatus::Running, DesignOp::Approve, true)
                .unwrap(),
            DesignSessionStatus::Approved
        );
        assert_eq!(
            evaluate_design_transition(DesignSessionStatus::Running, DesignOp::Fail, false)
                .unwrap(),
            DesignSessionStatus::Failed
        );
        assert!(
            evaluate_design_transition(DesignSessionStatus::Running, DesignOp::Delete, true)
                .is_err()
        );
        assert_eq!(
            evaluate_design_round_transition(
                DesignRoundStatus::Authoring,
                DesignRoundOp::BeginReview
            )
            .unwrap(),
            DesignRoundStatus::Reviewing
        );
        assert_eq!(
            evaluate_design_round_transition(DesignRoundStatus::Reviewing, DesignRoundOp::Complete)
                .unwrap(),
            DesignRoundStatus::Completed
        );
        assert!(evaluate_design_transition(
            DesignSessionStatus::PausedForHuman,
            DesignOp::Approve,
            false
        )
        .is_err());
        assert_eq!(
            evaluate_design_transition(
                DesignSessionStatus::PausedForHuman,
                DesignOp::Approve,
                true
            )
            .unwrap(),
            DesignSessionStatus::Approved
        );
        assert_eq!(
            evaluate_design_transition(DesignSessionStatus::Approved, DesignOp::Revise, true)
                .unwrap(),
            DesignSessionStatus::Running
        );

        let dup_rules = [
            design_edge(DesignState::Ready, DesignOp::Start, DesignState::Running),
            design_edge(DesignState::Ready, DesignOp::Start, DesignState::Failed),
        ];
        assert!(matches!(
            ha_ontology().transitions("DesignSession", &dup_rules),
            Err("TABLE_RULE_AMBIGUOUS")
        ));
        assert_eq!(
            design_transitions().transition(DesignState::Running, DesignOp::Delete, &true),
            Err("ONTOLOGY_TRANSITION_MISSING")
        );
        let ops_no_draft = enabled_design_operations(DesignSessionStatus::Approved, false);
        let approve_op = ops_no_draft
            .iter()
            .find(|o| o.op == DesignOp::Approve)
            .unwrap();
        assert!(!approve_op.enabled);
        assert_eq!(approve_op.reason.as_deref(), Some("该设计方案已批准"));
    }
}
