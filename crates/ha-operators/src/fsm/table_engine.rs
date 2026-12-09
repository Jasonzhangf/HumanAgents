//! Generic Zero-IO Declarative Table-Driven FSM Engine.
//!
//! Replaces repetitive hand-written `match` / `if` boilerplate across FSM operators with
//! pure static `const TRANSITIONS: &[TransitionRule<State, Op>]` data tables.

use super::EnabledOp;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransitionRule<S: Copy + Eq, Op: Copy + Eq> {
    pub from: S,
    pub op: Op,
    pub to: S,
}

impl<S: Copy + Eq, Op: Copy + Eq> TransitionRule<S, Op> {
    pub const fn new(from: S, op: Op, to: S) -> Self {
        Self { from, op, to }
    }
}

/// Computes `enabled_operations` strictly by looking up `(state, op)` in a declarative rule table.
pub fn table_enabled_operations<S, Op, F>(
    state: S,
    all_ops: &[Op],
    rules: &[TransitionRule<S, Op>],
    deny_reason: F,
) -> Vec<EnabledOp<Op>>
where
    S: Copy + Eq,
    Op: Copy + Eq,
    F: Fn(S, Op) -> &'static str,
{
    all_ops
        .iter()
        .map(|&op| {
            if rules.iter().any(|r| r.from == state && r.op == op) {
                EnabledOp::allow(op)
            } else {
                EnabledOp::deny(op, deny_reason(state, op))
            }
        })
        .collect()
}

/// Evaluates a state transition strictly by looking up `(state, op)` in a declarative rule table.
pub fn table_evaluate_transition<S, Op, F>(
    state: S,
    op: Op,
    rules: &[TransitionRule<S, Op>],
    deny_reason: F,
) -> Result<S, String>
where
    S: Copy + Eq,
    Op: Copy + Eq,
    F: Fn(S, Op) -> &'static str,
{
    if let Some(rule) = rules.iter().find(|r| r.from == state && r.op == op) {
        Ok(rule.to)
    } else {
        Err(deny_reason(state, op).to_string())
    }
}

/// Zero-allocation check whether `(state, op)` is allowed by a declarative rule table.
pub fn table_is_op_enabled<S: Copy + Eq, Op: Copy + Eq>(
    state: S,
    op: Op,
    rules: &[TransitionRule<S, Op>],
) -> bool {
    rules.iter().any(|r| r.from == state && r.op == op)
}
