//! Pure Table-Driven FSM Operator for Memory Reconcile Runs and Conflict Adjudication.
//!
//! Replaces raw string status checks (`"running"`, `"open"`, `"resolved_bug"`, `"resolved_memory"`,
//! `"dismissed"`) in `ha-runtime/src/memory/reconcile.rs` with fail-closed `table_engine` tables.

use super::table_engine::{
    declare_ontology_transitions, ontology_enabled_operations, ontology_evaluate_transition,
    TransitionRule,
};
use super::EnabledOp;
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// 1. Memory Reconcile Run FSM
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryReconcileRunState {
    Running,
    Completed,
    Failed,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryReconcileRunOp {
    Complete,
    Fail,
}

const RUN_STATE_STR_TABLE: &[(MemoryReconcileRunState, &str)] = &[
    (MemoryReconcileRunState::Running, "running"),
    (MemoryReconcileRunState::Completed, "completed"),
    (MemoryReconcileRunState::Failed, "failed"),
];

const ALL_RUN_OPS: &[MemoryReconcileRunOp] = &[
    MemoryReconcileRunOp::Complete,
    MemoryReconcileRunOp::Fail,
];

// @table:transitions object=MemoryReconcile module=memory-reconcile initial=Running terminal=Completed,Failed
const MEMORY_RECONCILE_RUN_TRANSITIONS: &[TransitionRule<
    MemoryReconcileRunState,
    MemoryReconcileRunOp,
>] = &[
    TransitionRule::new(
        MemoryReconcileRunState::Running,
        MemoryReconcileRunOp::Complete,
        MemoryReconcileRunState::Completed,
    ),
    TransitionRule::new(
        MemoryReconcileRunState::Running,
        MemoryReconcileRunOp::Fail,
        MemoryReconcileRunState::Failed,
    ),
];

declare_ontology_transitions!(
    pub(crate) fn memory_reconcile_run_transitions(
        "MemoryReconcileLedger",
        MEMORY_RECONCILE_RUN_TRANSITIONS: TransitionRule<MemoryReconcileRunState, MemoryReconcileRunOp>
    )
);

impl MemoryReconcileRunState {
    pub fn parse_str(raw: &str) -> Self {
        let needle = raw.trim();
        appsdk_table_engine::find_rule(RUN_STATE_STR_TABLE, |(_, label)| {
            label.eq_ignore_ascii_case(needle)
        })
        .expect("RUN_STATE_STR_TABLE must have unique labels")
        .map(|(st, _)| *st)
        .unwrap_or(Self::Unknown)
    }

    pub fn as_str(self) -> &'static str {
        appsdk_table_engine::find_rule(RUN_STATE_STR_TABLE, |(st, _)| *st == self)
            .expect("RUN_STATE_STR_TABLE must have unique states")
            .map(|(_, label)| *label)
            .unwrap_or("unknown")
    }
}

fn run_deny_reason(state: MemoryReconcileRunState, _op: MemoryReconcileRunOp) -> &'static str {
    match state {
        MemoryReconcileRunState::Completed | MemoryReconcileRunState::Failed => {
            "记忆核对运行已终结，禁止重复收敛"
        }
        MemoryReconcileRunState::Unknown => "未知记忆核对运行状态（fail-closed 拒绝迁移）",
        MemoryReconcileRunState::Running => "当前运行状态不允许该操作",
    }
}

pub fn enabled_memory_reconcile_run_ops(
    state: MemoryReconcileRunState,
) -> Vec<EnabledOp<MemoryReconcileRunOp>> {
    ontology_enabled_operations(
        memory_reconcile_run_transitions(),
        state,
        ALL_RUN_OPS,
        &(),
        run_deny_reason,
    )
}

pub fn evaluate_memory_reconcile_run_transition(
    state: MemoryReconcileRunState,
    op: MemoryReconcileRunOp,
) -> Result<MemoryReconcileRunState, String> {
    ontology_evaluate_transition(memory_reconcile_run_transitions(), state, op, &(), run_deny_reason)
}

// ---------------------------------------------------------------------------
// 2. Memory Reconcile Conflict Adjudication FSM
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryConflictState {
    Open,
    ResolvedBug,
    ResolvedMemory,
    Dismissed,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryConflictOp {
    FixCode,
    UpdateMemory,
    Dismiss,
}

const CONFLICT_STATE_STR_TABLE: &[(MemoryConflictState, &str)] = &[
    (MemoryConflictState::Open, "open"),
    (MemoryConflictState::ResolvedBug, "resolved_bug"),
    (MemoryConflictState::ResolvedMemory, "resolved_memory"),
    (MemoryConflictState::Dismissed, "dismissed"),
];

const CONFLICT_ACTION_OP_TABLE: &[(&str, MemoryConflictOp)] = &[
    ("fix_code", MemoryConflictOp::FixCode),
    ("update_memory", MemoryConflictOp::UpdateMemory),
    ("dismiss", MemoryConflictOp::Dismiss),
];

const ALL_CONFLICT_OPS: &[MemoryConflictOp] = &[
    MemoryConflictOp::FixCode,
    MemoryConflictOp::UpdateMemory,
    MemoryConflictOp::Dismiss,
];

const MEMORY_CONFLICT_TRANSITIONS: &[TransitionRule<MemoryConflictState, MemoryConflictOp>] = &[
    TransitionRule::new(
        MemoryConflictState::Open,
        MemoryConflictOp::FixCode,
        MemoryConflictState::ResolvedBug,
    ),
    TransitionRule::new(
        MemoryConflictState::Open,
        MemoryConflictOp::UpdateMemory,
        MemoryConflictState::ResolvedMemory,
    ),
    TransitionRule::new(
        MemoryConflictState::Open,
        MemoryConflictOp::Dismiss,
        MemoryConflictState::Dismissed,
    ),
];

declare_ontology_transitions!(
    pub(crate) fn memory_conflict_transitions(
        "MemoryReconcileLedger",
        MEMORY_CONFLICT_TRANSITIONS: TransitionRule<MemoryConflictState, MemoryConflictOp>
    )
);

impl MemoryConflictState {
    pub fn parse_str(raw: &str) -> Self {
        let needle = raw.trim();
        appsdk_table_engine::find_rule(CONFLICT_STATE_STR_TABLE, |(_, label)| {
            label.eq_ignore_ascii_case(needle)
        })
        .expect("CONFLICT_STATE_STR_TABLE must have unique labels")
        .map(|(st, _)| *st)
        .unwrap_or(Self::Unknown)
    }

    pub fn as_str(self) -> &'static str {
        appsdk_table_engine::find_rule(CONFLICT_STATE_STR_TABLE, |(st, _)| *st == self)
            .expect("CONFLICT_STATE_STR_TABLE must have unique states")
            .map(|(_, label)| *label)
            .unwrap_or("unknown")
    }
}

pub fn parse_memory_conflict_op(action: &str) -> Result<MemoryConflictOp, String> {
    let clean = action.trim();
    appsdk_table_engine::find_rule(CONFLICT_ACTION_OP_TABLE, |(label, _)| *label == clean)
        .map_err(|code| format!("CONFLICT_ACTION_OP_TABLE error: {code}"))?
        .map(|(_, op)| *op)
        .ok_or_else(|| {
            format!(
                "unsupported reconcile action: {clean} (expected fix_code | update_memory | dismiss)"
            )
        })
}

fn conflict_deny_reason(state: MemoryConflictState, _op: MemoryConflictOp) -> &'static str {
    match state {
        MemoryConflictState::Open => "当前冲突状态不允许该裁决操作",
        MemoryConflictState::ResolvedBug
        | MemoryConflictState::ResolvedMemory
        | MemoryConflictState::Dismissed => "该冲突已裁决收口，不可重复裁决",
        MemoryConflictState::Unknown => "未知冲突状态（fail-closed 拒绝裁决）",
    }
}

pub fn enabled_memory_conflict_ops(
    state: MemoryConflictState,
) -> Vec<EnabledOp<MemoryConflictOp>> {
    ontology_enabled_operations(
        memory_conflict_transitions(),
        state,
        ALL_CONFLICT_OPS,
        &(),
        conflict_deny_reason,
    )
}

pub fn evaluate_memory_conflict_transition(
    state: MemoryConflictState,
    op: MemoryConflictOp,
) -> Result<MemoryConflictState, String> {
    ontology_evaluate_transition(memory_conflict_transitions(), state, op, &(), conflict_deny_reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_reconcile_run_and_conflict_fsms_enforce_fail_closed_transitions() {
        assert_eq!(
            evaluate_memory_reconcile_run_transition(
                MemoryReconcileRunState::Running,
                MemoryReconcileRunOp::Complete
            )
            .unwrap(),
            MemoryReconcileRunState::Completed
        );
        assert!(evaluate_memory_reconcile_run_transition(
            MemoryReconcileRunState::Completed,
            MemoryReconcileRunOp::Fail
        )
        .is_err());
        assert!(evaluate_memory_reconcile_run_transition(
            MemoryReconcileRunState::Unknown,
            MemoryReconcileRunOp::Complete
        )
        .is_err());

        let op = parse_memory_conflict_op("fix_code").unwrap();
        let next = evaluate_memory_conflict_transition(MemoryConflictState::Open, op).unwrap();
        assert_eq!(next, MemoryConflictState::ResolvedBug);
        assert_eq!(next.as_str(), "resolved_bug");

        // Resolved conflicts cannot be adjudicated a second time
        assert!(evaluate_memory_conflict_transition(
            MemoryConflictState::ResolvedBug,
            MemoryConflictOp::Dismiss
        )
        .is_err());
        assert!(parse_memory_conflict_op("bogus").is_err());
    }
}
